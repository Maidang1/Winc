//! 分 Agent 的非破坏性会话回退（Fork）、重启参数构造与 Antigravity `/rewind` 屏幕解析。
//!
//! Claude Code、Codex、pi 与 omp 都采用「复制截断成新会话文件 + 新 UUID」的方式，
//! 绝不直接改写原会话文件。

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use winc_config::Json;

use crate::transcript::ChatAgent;

/// 回退模式（对应弹窗中的三选一）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RewindMode {
    /// 同时恢复代码与对话。
    Both,
    /// 仅恢复对话（保留当前工作区代码）。
    Conversation,
    /// 仅恢复代码（保留当前对话）。
    Code,
}

/// 一条可回退的用户消息节点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewindPoint {
    /// 对应 `Transcript::items()` / `ChatView::rows` 中的下标。
    pub row_index: usize,
    /// 节点编号。
    pub id: String,
    /// 用户消息原文。
    pub text: String,
    /// 消息时间戳（Unix 毫秒）。
    pub timestamp_ms: Option<i64>,
    /// 该行在原 JSONL 中的起始字节偏移。
    pub byte_offset: Option<u64>,
    /// 活动窗口起点（毫秒）。
    pub activity_before_ms: Option<i64>,
    /// 活动窗口终点（毫秒）。
    pub activity_after_ms: Option<i64>,
    /// 匹配到的 Git shadow checkpoint tree SHA。
    pub checkpoint_tree: Option<String>,
    /// 当前节点支持的回退模式集合。
    pub modes: Vec<RewindMode>,
}

/// 非破坏性分叉生成的新会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForkedSession {
    /// 新会话 UUID。
    pub session_id: String,
    /// 传给 `--resume` / `resume` / `--session` 的参数（pi 为新文件路径）。
    pub resume_arg: String,
    /// 写出的新会话文件路径。
    pub file: PathBuf,
}

/// 该 agent 是否支持对话回退。
#[must_use]
pub fn supports_conversation_rewind(agent: ChatAgent) -> bool {
    matches!(
        agent,
        ChatAgent::Claude
            | ChatAgent::Codex
            | ChatAgent::Pi
            | ChatAgent::Omp
            | ChatAgent::Antigravity
    )
}

/// 该 agent 是否支持基于本地 JSONL 文件的非破坏性 Fork。
#[must_use]
pub fn supports_file_fork(agent: ChatAgent) -> bool {
    matches!(
        agent,
        ChatAgent::Claude | ChatAgent::Codex | ChatAgent::Pi | ChatAgent::Omp
    )
}

/// 分叉 Claude Code 会话文件：截取 `0..byte_offset`，剥除尾部快照/队列行并替换 `sessionId`。
///
/// # Errors
///
/// 读取原文件或写入新会话文件失败时返回错误描述。
pub fn fork_claude(path: &Path, byte_offset: u64) -> Result<ForkedSession, String> {
    let new_id = new_uuid_v4();
    let prefix = read_prefix(path, byte_offset)?;
    let lines = split_non_empty_lines(&prefix);
    let mut keep = lines.len();
    while keep > 0 {
        let line = std::str::from_utf8(lines[keep - 1]).unwrap_or_default();
        let Some(json) = Json::parse(line) else {
            break;
        };
        let kind = json.get("type").and_then(Json::as_str).unwrap_or_default();
        if kind == "file-history-snapshot"
            || kind == "queue-operation"
            || kind.starts_with("api-request")
        {
            keep -= 1;
        } else {
            break;
        }
    }
    let mut out = String::new();
    for line in &lines[..keep] {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    let replaced = replace_json_session_id(&out, &new_id);
    let dir = path
        .parent()
        .ok_or_else(|| "claude transcript has no parent directory".to_owned())?;
    let dest = dir.join(format!("{new_id}.jsonl"));
    atomic_write(&dest, replaced.as_bytes())?;
    Ok(ForkedSession {
        resume_arg: new_id.clone(),
        session_id: new_id,
        file: dest,
    })
}

/// 分叉 Codex rollout 会话文件：回溯到同轮 `task_started` 之前并重写 `session_meta.payload.id`。
///
/// # Errors
///
/// 文件缺少 `session_meta` 头或读写失败时返回错误描述。
pub fn fork_codex(path: &Path, byte_offset: u64) -> Result<ForkedSession, String> {
    fork_codex_prefix(path, byte_offset, true)
}

// 回退时丢弃尚未完成的轮次。从指定消息开分支时保留该消息，包括刚开始的用户轮次。
pub(crate) fn fork_codex_prefix(
    path: &Path,
    byte_offset: u64,
    rewind: bool,
) -> Result<ForkedSession, String> {
    let new_id = new_uuid_v4();
    let prefix = read_prefix(path, byte_offset)?;
    let lines = split_non_empty_lines(&prefix);
    if lines.is_empty() {
        return Err("the session has no header".to_owned());
    }
    let mut keep = lines.len();
    for idx in (1..lines.len()).rev().take_while(|_| rewind) {
        let line = std::str::from_utf8(lines[idx]).unwrap_or_default();
        if is_codex_assistant_or_tool(line) {
            break;
        }
        if let Some(json) = Json::parse(line)
            && json.get("type").and_then(Json::as_str) == Some("event_msg")
            && json
                .get("payload")
                .and_then(|p| p.get("type"))
                .and_then(Json::as_str)
                == Some("task_started")
        {
            keep = idx;
            break;
        }
    }
    let header_str = std::str::from_utf8(lines[0]).map_err(|_| "invalid utf-8 header")?;
    let mut header = Json::parse(header_str).ok_or("the session has no session_meta")?;
    if header.get("type").and_then(Json::as_str) != Some("session_meta") {
        return Err("the session has no session_meta".to_owned());
    }
    let updated_header = rewrite_codex_meta_id(&mut header, &new_id)?;
    let mut out = String::new();
    out.push_str(&updated_header);
    out.push('\n');
    for line in &lines[1..keep] {
        out.push_str(&String::from_utf8_lossy(line));
        out.push('\n');
    }
    let (year, month, day, hour, minute, second) = utc_now_parts();
    let dest_dir = codex_sessions_dir(path)
        .join(format!("{year:04}"))
        .join(format!("{month:02}"))
        .join(format!("{day:02}"));
    let dest = dest_dir.join(format!(
        "rollout-{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}-{new_id}.jsonl"
    ));
    atomic_write(&dest, out.as_bytes())?;
    Ok(ForkedSession {
        resume_arg: new_id.clone(),
        session_id: new_id,
        file: dest,
    })
}

/// 分叉 pi / omp 会话文件：沿 `parentId` 链路回溯保留 `target_msg_id` 的所有祖先节点。
///
/// # Errors
///
/// 找不到 session 头、找不到目标消息或文件读写失败时返回错误描述。
pub fn fork_pi(path: &Path, target_msg_id: &str) -> Result<ForkedSession, String> {
    fork_pi_chain(path, target_msg_id, false)
}

pub(crate) fn fork_pi_chain(
    path: &Path,
    target_msg_id: &str,
    include_target: bool,
) -> Result<ForkedSession, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read pi transcript: {e}"))?;
    let lines: Vec<&str> = raw.split('\n').collect();
    let mut header_idx: Option<usize> = None;
    let mut parsed: Vec<Option<Json>> = Vec::with_capacity(lines.len());
    let mut by_id: HashMap<String, (usize, Option<String>)> = HashMap::new();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            parsed.push(None);
            continue;
        }
        let json = Json::parse(trimmed);
        if let Some(j) = &json {
            if j.get("type").and_then(Json::as_str) == Some("session") && header_idx.is_none() {
                header_idx = Some(idx);
            } else if let Some(id) = j.get("id").and_then(Json::as_str) {
                let parent = j.get("parentId").and_then(Json::as_str).map(str::to_owned);
                by_id.insert(id.to_owned(), (idx, parent));
            }
        }
        parsed.push(json);
    }
    let header_idx = header_idx.ok_or_else(|| "the session has no header".to_owned())?;
    let target = by_id
        .get(target_msg_id)
        .ok_or_else(|| "the message is not in the session".to_owned())?;

    let mut ancestors = Vec::new();
    if include_target {
        ancestors.push(target.0);
    }
    let mut visited = HashSet::new();
    visited.insert(target_msg_id.to_owned());
    let mut cursor = target.1.clone();
    while let Some(pid) = cursor {
        if !visited.insert(pid.clone()) {
            break;
        }
        let Some((line_idx, next_parent)) = by_id.get(&pid) else {
            break;
        };
        ancestors.push(*line_idx);
        cursor = next_parent.clone();
    }
    ancestors.sort_unstable();

    let new_id = new_uuid_v4();
    let (year, month, day, hour, minute, second) = utc_now_parts();
    let ts_iso = format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z");
    let ts_file = format!("{year:04}-{month:02}-{day:02}T{hour:02}-{minute:02}-{second:02}-000Z");

    let mut out = String::new();
    for (idx, item) in parsed.iter().enumerate().take(header_idx) {
        if let Some(j) = item
            && j.get("parentId").is_none()
            && j.get("type").and_then(Json::as_str) != Some("session")
        {
            out.push_str(lines[idx]);
            out.push('\n');
        }
    }
    let header_json = parsed[header_idx]
        .as_ref()
        .ok_or_else(|| "invalid session header".to_owned())?;
    let mut header_fields: Vec<(String, Json)> = header_json
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    set_json_field(&mut header_fields, "id", Json::String(new_id.clone()));
    set_json_field(&mut header_fields, "timestamp", Json::String(ts_iso));
    set_json_field(
        &mut header_fields,
        "parentSession",
        Json::String(path.to_string_lossy().into_owned()),
    );
    out.push_str(&Json::object(header_fields).compact());
    out.push('\n');
    for line_idx in ancestors {
        out.push_str(lines[line_idx]);
        out.push('\n');
    }

    let dir = path
        .parent()
        .ok_or_else(|| "pi transcript has no parent directory".to_owned())?;
    let dest = dir.join(format!("{ts_file}_{new_id}.jsonl"));
    atomic_write(&dest, out.as_bytes())?;
    Ok(ForkedSession {
        resume_arg: dest.to_string_lossy().into_owned(),
        session_id: new_id,
        file: dest,
    })
}

/// 过滤并保留可跨重启复用的 agent CLI 参数，剔除旧 `--resume` / `--session` / 位置参数。
#[must_use]
pub fn filter_agent_flags(agent: ChatAgent, argv: &[String]) -> Vec<String> {
    let start = argv
        .iter()
        .position(|arg| {
            let base = arg.rsplit(['/', '\\']).next().unwrap_or(arg);
            let lower = base.to_ascii_lowercase();
            agent.programs().contains(&lower.as_str())
        })
        .map_or(0, |i| i + 1);
    let args = &argv[start..];
    let mut out = Vec::new();
    let mut i = 0;
    let value_flags: &[&str] = match agent {
        ChatAgent::Claude => &[
            "--model",
            "--permission-mode",
            "--settings",
            "--agent",
            "--agents",
            "--append-system-prompt",
            "--system-prompt",
            "--fallback-model",
            "--setting-sources",
            "--plugin-dir",
            "--output-format",
            "--input-format",
            "--max-turns",
            "--name",
            "--add-dir",
            "--mcp-config",
            "--allowedTools",
            "--allowed-tools",
            "--disallowedTools",
            "--disallowed-tools",
            "--betas",
            "--tools",
        ],
        ChatAgent::Codex => &[
            "-m",
            "--model",
            "-c",
            "--config",
            "-p",
            "--profile",
            "-s",
            "--sandbox",
            "-a",
            "--ask-for-approval",
            "-C",
            "--cd",
            "--add-dir",
        ],
        ChatAgent::Pi | ChatAgent::Omp => &[
            "--model",
            "--provider",
            "--thinking",
            "--system-prompt",
            "--append-system-prompt",
            "--tools",
        ],
        _ => &[],
    };
    let drop_value_flags = ["-r", "--resume", "--session", "--session-id"];
    let drop_bool_flags = ["-c", "--continue", "--fork-session"];
    let drop_subcommands = ["resume", "fork"];

    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            if drop_subcommands.contains(&arg.as_str())
                && i + 1 < args.len()
                && !args[i + 1].starts_with('-')
            {
                i += 2;
            } else {
                i += 1;
            }
            continue;
        }
        let (flag, has_eq) = match arg.split_once('=') {
            Some((k, _)) => (k, true),
            None => (arg.as_str(), false),
        };
        if drop_bool_flags.contains(&flag) && !(agent == ChatAgent::Codex && flag == "-c") {
            i += 1;
            continue;
        }
        if drop_value_flags.contains(&flag) {
            i += if has_eq { 1 } else { 2 };
            continue;
        }
        out.push(arg.clone());
        if !has_eq && value_flags.contains(&flag) && i + 1 < args.len() {
            out.push(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

/// 构造恢复到新分叉会话的完整启动参数。
#[must_use]
pub fn build_resume_argv(
    agent: ChatAgent,
    original_argv: &[String],
    resume_arg: &str,
) -> Vec<String> {
    let program = original_argv
        .iter()
        .find(|arg| {
            let base = arg.rsplit(['/', '\\']).next().unwrap_or(arg);
            let lower = base.to_ascii_lowercase();
            agent.programs().contains(&lower.as_str())
        })
        .cloned()
        .unwrap_or_else(|| agent.programs()[0].to_owned());
    let flags = filter_agent_flags(agent, original_argv);
    let mut argv = vec![program];
    match agent {
        ChatAgent::Codex => {
            if !flags.iter().any(|f| f == "--no-daemon") {
                argv.push("--no-daemon".to_owned());
            }
            argv.extend(flags);
            argv.push("resume".to_owned());
            argv.push(resume_arg.to_owned());
        }
        ChatAgent::Pi => {
            argv.extend(flags);
            argv.push("--session".to_owned());
            argv.push(resume_arg.to_owned());
        }
        _ => {
            argv.extend(flags);
            argv.push("--resume".to_owned());
            argv.push(resume_arg.to_owned());
        }
    }
    argv
}

/// 判断 `hc` 终端根进程是否本身就是 `agent`（区分直接拉起 vs shell 内手动启动）。
#[must_use]
pub fn is_direct_agent_terminal(term_argv: &[String], agent: ChatAgent) -> bool {
    let Some(first) = term_argv.first() else {
        return false;
    };
    let base = first.rsplit(['/', '\\']).next().unwrap_or(first);
    let lower = base.to_ascii_lowercase();
    agent.programs().contains(&lower.as_str())
}

/// 从 Antigravity `/rewind` 可见屏幕文本中提取当前高亮行的文字。
#[must_use]
pub fn parse_agy_rewind_highlight(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().collect();
    let header = lines
        .iter()
        .position(|line| line.contains("Rewind Conversation"))?;
    for line in &lines[header + 1..] {
        let trimmed = line.trim_start();
        let rest = trimmed
            .strip_prefix('>')
            .or_else(|| trimmed.strip_prefix('❯'))
            .or_else(|| trimmed.strip_prefix('›'));
        if let Some(rest) = rest {
            let text = rest.trim();
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
    }
    None
}

/// 校验 Antigravity `/rewind` 高亮行是否与预期用户消息匹配。
#[must_use]
pub fn agy_highlight_matches(highlighted: &str, expected: &str) -> bool {
    let norm = |s: &str| {
        s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    let h = norm(highlighted)
        .trim_end_matches('…')
        .trim_end_matches("...")
        .trim()
        .to_owned();
    let e = norm(expected);
    if h.is_empty() || e.is_empty() {
        return false;
    }
    e.starts_with(&h) || h.starts_with(&e)
}

fn read_prefix(path: &Path, byte_offset: u64) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|e| format!("open transcript: {e}"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("seek transcript: {e}"))?;
    let mut buf = Vec::with_capacity(byte_offset.min(1 << 20) as usize);
    file.take(byte_offset)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read transcript: {e}"))?;
    Ok(buf)
}

fn split_non_empty_lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes
        .split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .filter(|l| !l.is_empty())
        .collect()
}

fn replace_json_session_id(text: &str, new_id: &str) -> String {
    const KEY: &str = "\"sessionId\":\"";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find(KEY) {
        out.push_str(&rest[..pos + KEY.len()]);
        let after = &rest[pos + KEY.len()..];
        if let Some(end) = after.find('"') {
            let old = &after[..end];
            if old.len() >= 8 && old.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
                out.push_str(new_id);
            } else {
                out.push_str(old);
            }
            rest = &after[end..];
        } else {
            out.push_str(after);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn is_codex_assistant_or_tool(line: &str) -> bool {
    if !line.contains("\"response_item\"") {
        return false;
    }
    line.contains("\"role\":\"assistant\"")
        || line.contains("\"type\":\"function_call\"")
        || line.contains("\"type\":\"custom_tool_call\"")
        || line.contains("\"type\":\"local_shell_call\"")
        || line.contains("\"type\":\"reasoning\"")
        || line.contains("\"type\":\"web_search_call\"")
}

fn rewrite_codex_meta_id(header: &mut Json, new_id: &str) -> Result<String, String> {
    let Some(root) = header.as_object() else {
        return Err("invalid session_meta object".to_owned());
    };
    let mut top: Vec<(String, Json)> = root.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let payload = top
        .iter()
        .find(|(k, _)| k == "payload")
        .and_then(|(_, v)| v.as_object())
        .ok_or_else(|| "the session has no session_meta payload".to_owned())?;
    let mut pfields: Vec<(String, Json)> = payload
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    set_json_field(&mut pfields, "id", Json::String(new_id.to_owned()));
    if pfields.iter().any(|(k, _)| k == "session_id") {
        set_json_field(&mut pfields, "session_id", Json::String(new_id.to_owned()));
    }
    set_json_field(&mut top, "payload", Json::object(pfields));
    Ok(Json::object(top).compact())
}

fn set_json_field(fields: &mut Vec<(String, Json)>, key: &str, value: Json) {
    if let Some((_, slot)) = fields.iter_mut().find(|(k, _)| k == key) {
        *slot = value;
    } else {
        fields.push((key.to_owned(), value));
    }
}

fn codex_sessions_dir(path: &Path) -> PathBuf {
    let marker = format!(
        "{}sessions{}",
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR
    );
    let raw = path.to_string_lossy();
    if let Some(pos) = raw.rfind(&marker) {
        PathBuf::from(&raw[..pos + marker.len() - 1])
    } else {
        path.parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    }
}

fn atomic_write(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create fork dir: {e}"))?;
    }
    let tmp = dest.with_extension(format!("tmp-{}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("write fork file: {e}"))?;
    fs::rename(&tmp, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename fork file: {e}")
    })
}

fn new_uuid_v4() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut b = [0u8; 16];
    let filled = File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok();
    if !filled {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let hi = (nanos as u64) ^ (u64::from(std::process::id()) << 16) ^ seq.rotate_left(7);
        let lo = ((nanos >> 64) as u64) ^ seq.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        b[..8].copy_from_slice(&hi.to_le_bytes());
        b[8..].copy_from_slice(&lo.to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0],
        b[1],
        b[2],
        b[3],
        b[4],
        b[5],
        b[6],
        b[7],
        b[8],
        b[9],
        b[10],
        b[11],
        b[12],
        b[13],
        b[14],
        b[15]
    )
}

fn utc_now_parts() -> (i64, i64, i64, i64, i64, i64) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;
    let (year, month, day) = civil_from_days(days);
    (year, month, day, hour, minute, second)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + i64::from(m <= 2), m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("winc-agent-rewind-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fork_claude_strips_trailing_snapshots_and_rewrites_session_id() {
        let dir = test_dir("claude");
        let path = dir.join("11111111-1111-4111-8111-111111111111.jsonl");
        let l1 = r#"{"type":"user","sessionId":"11111111-1111-4111-8111-111111111111","message":{"content":"first"}}"#;
        let l2 = r#"{"type":"assistant","sessionId":"11111111-1111-4111-8111-111111111111","message":{"content":"ok"}}"#;
        let l3 = r#"{"type":"file-history-snapshot","sessionId":"11111111-1111-4111-8111-111111111111"}"#;
        let l4 = r#"{"type":"user","sessionId":"11111111-1111-4111-8111-111111111111","message":{"content":"second"}}"#;
        let content = format!("{l1}\n{l2}\n{l3}\n{l4}\n");
        let offset = (l1.len() + 1 + l2.len() + 1 + l3.len() + 1) as u64;
        fs::write(&path, &content).unwrap();

        let forked = fork_claude(&path, offset).unwrap();
        assert_ne!(forked.session_id, "11111111-1111-4111-8111-111111111111");
        let text = fs::read_to_string(&forked.file).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains(&forked.session_id));
        assert!(!text.contains("file-history-snapshot"));
        assert!(!text.contains("second"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_codex_rewrites_meta_and_drops_pending_task_started() {
        let dir = test_dir("codex");
        let sessions = dir.join("sessions").join("2026").join("12").join("26");
        fs::create_dir_all(&sessions).unwrap();
        let path = sessions.join("rollout-old.jsonl");
        let h = r#"{"type":"session_meta","payload":{"id":"old-id","session_id":"old-id"}}"#;
        let t1 = r#"{"type":"event_msg","payload":{"type":"task_started"}}"#;
        let u1 =
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":"hi"}}"#;
        let content = format!("{h}\n{t1}\n{u1}\n");
        let offset = (h.len() + 1 + t1.len() + 1) as u64;
        fs::write(&path, &content).unwrap();

        let forked = fork_codex(&path, offset).unwrap();
        let text = fs::read_to_string(&forked.file).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains(&forked.session_id));
        assert!(!lines[0].contains("old-id"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_pi_walks_parent_chain() {
        let dir = test_dir("pi");
        let path = dir.join("pi.jsonl");
        let content = [
            r#"{"type":"session","id":"sess-1","timestamp":"2026-01-01T00:00:00Z"}"#,
            r#"{"type":"message","id":"m1","parentId":null,"message":{"role":"user","content":"one"}}"#,
            r#"{"type":"message","id":"m2","parentId":"m1","message":{"role":"assistant","content":"ok"}}"#,
            r#"{"type":"message","id":"m-side","parentId":"m1","message":{"role":"user","content":"ignored"}}"#,
            r#"{"type":"message","id":"m3","parentId":"m2","message":{"role":"user","content":"target"}}"#,
        ]
        .join("\n")
            + "\n";
        fs::write(&path, &content).unwrap();

        let forked = fork_pi(&path, "m3").unwrap();
        let text = fs::read_to_string(&forked.file).unwrap();
        assert!(text.contains(&forked.session_id));
        assert!(text.contains("\"id\":\"m1\""));
        assert!(text.contains("\"id\":\"m2\""));
        assert!(!text.contains("m-side"));
        assert!(!text.contains("\"id\":\"m3\""));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filters_flags_builds_resume_argv_and_parses_agy_screen() {
        let claude_argv: Vec<String> = [
            "claude",
            "--model",
            "opus",
            "--resume",
            "old-session",
            "--dangerously-skip-permissions",
            "initial prompt",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        assert_eq!(
            build_resume_argv(ChatAgent::Claude, &claude_argv, "new-session"),
            [
                "claude",
                "--model",
                "opus",
                "--dangerously-skip-permissions",
                "--resume",
                "new-session",
            ]
        );
        assert!(is_direct_agent_terminal(&claude_argv, ChatAgent::Claude));
        assert!(!is_direct_agent_terminal(
            &["zsh".into()],
            ChatAgent::Claude
        ));

        let codex_argv: Vec<String> = ["codex", "-m", "gpt-5", "resume", "old-id"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(
            build_resume_argv(ChatAgent::Codex, &codex_argv, "new-id"),
            ["codex", "--no-daemon", "-m", "gpt-5", "resume", "new-id"]
        );

        let screen = "Rewind Conversation\n  first message\n❯ second message…\n";
        let hi = parse_agy_rewind_highlight(screen).unwrap();
        assert_eq!(hi, "second message…");
        assert!(agy_highlight_matches(&hi, "second message with more text"));
        assert!(!agy_highlight_matches("message", "other message entirely"));
    }
}
