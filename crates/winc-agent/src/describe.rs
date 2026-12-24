//! 终端的显示信息提取：种类、图标类别、名称、任务说明与用时。

use crate::Terminal;

/// 运行时包装器：前台程序是这些命令时，继续检查其 `argv` 以识别实际运行的 agent。
const WRAPPERS: &[&str] = &[
    "node", "nodejs", "bun", "deno", "python", "python3", "npx", "env",
];

/// 常见的 shell 程序名。
const SHELLS: &[&str] = &["sh", "zsh", "bash", "fish", "nu", "pwsh", "powershell", "cmd"];

/// 已知 agent 名称（用于过滤判断）。
const KNOWN_AGENTS: &[&str] = &[
    "claude",
    "claude-code",
    "codex",
    "antigravity",
    "agy",
    "opencode",
    "pi",
    "aider",
    "gemini",
    "goose",
    "amp",
];

/// 提取路径或命令名的基本文件名（同时处理 `/` 和 `\`）。
fn basename(raw: &str) -> &str {
    raw.rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw)
        .trim_end_matches(".exe")
}

fn is_wrapper(name: &str) -> bool {
    let lower = basename(name).to_ascii_lowercase();
    WRAPPERS.contains(&lower.as_str())
}

fn is_shell(name: &str) -> bool {
    let lower = basename(name).to_ascii_lowercase();
    SHELLS.contains(&lower.as_str())
}

fn is_known_name(raw: &str) -> bool {
    let lower = basename(raw).to_ascii_lowercase();
    KNOWN_AGENTS.contains(&lower.as_str())
}

/// 从可选进程名和 `argv` 解析实际运行的程序名；若首项是 `node` 等运行时包装器，则跳过选项查找脚本名。
fn program_from_argv(name: Option<&str>, argv: &[String]) -> Option<String> {
    let head = name
        .filter(|s| !s.is_empty())
        .or_else(|| argv.first().map(String::as_str).filter(|s| !s.is_empty()))?;
    if !is_wrapper(head) {
        return Some(basename(head).to_owned());
    }
    // 跳过运行时自身与选项参数，找到真正执行的脚本或子程序。
    for arg in argv.iter().skip(1) {
        if arg == "--" {
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        let base = basename(arg);
        if !base.is_empty() && !base.contains('=') {
            return Some(base.to_owned());
        }
    }
    Some(basename(head).to_owned())
}

/// 判断终端当前或自报的程序是否为已知 agent。
#[must_use]
pub fn is_known_agent(term: &Terminal) -> bool {
    if term
        .status
        .as_ref()
        .and_then(|s| s.app.as_deref())
        .is_some_and(is_known_name)
    {
        return true;
    }
    if let Some(fg) = &term.foreground
        && program_from_argv(Some(&fg.name), &fg.argv)
            .as_deref()
            .is_some_and(is_known_name)
    {
        return true;
    }
    false
}

/// 终端的种类：`status.app` → 前台程序名 → `argv[0]`。
#[must_use]
pub fn kind(term: &Terminal) -> String {
    if let Some(app) = term
        .status
        .as_ref()
        .and_then(|s| s.app.as_deref())
        .filter(|s| !s.is_empty())
    {
        return app.to_owned();
    }
    if let Some(fg) = &term.foreground
        && let Some(prog) = program_from_argv(Some(&fg.name), &fg.argv)
    {
        return prog;
    }
    if let Some(prog) = program_from_argv(None, &term.argv) {
        return prog;
    }
    "terminal".to_owned()
}

/// 归一化到内置图标标识；没有内置图标时返回 `None`（界面显示通用终端图标）。
#[must_use]
pub fn icon_kind(term: &Terminal) -> Option<&'static str> {
    let lower = basename(&kind(term)).to_ascii_lowercase();
    match lower.as_str() {
        "claude" | "claude-code" => Some("claude"),
        "codex" => Some("codex"),
        "antigravity" | "agy" => Some("antigravity"),
        _ => None,
    }
}

/// 终端的显示名称：`name` → 种类加地址。
#[must_use]
pub fn name(term: &Terminal) -> String {
    if let Some(name) = term.name.as_deref().filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    format!("{} {}", kind(term), term.address)
}

/// 已知需要吃掉下一个参数的 `claude` / `codex` 命令行选项。
fn takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--model"
            | "-m"
            | "--profile"
            | "-p"
            | "--cwd"
            | "-C"
            | "--sandbox"
            | "-s"
            | "--approval-mode"
            | "-a"
            | "--permission-mode"
            | "--max-turns"
            | "--output-format"
            | "--input-format"
            | "--resume"
            | "-r"
            | "--add-dir"
            | "--config"
            | "-c"
            | "--provider"
            | "--thinking"
            | "--effort"
            | "--append-system-prompt"
            | "--system-prompt"
            | "--allowedTools"
            | "--disallowedTools"
            | "--settings"
    )
}

/// 跳过后会失去「首个位置参数即任务」语义的子命令。
fn is_subcommand(word: &str) -> bool {
    matches!(
        word,
        "mcp" | "config" | "login" | "logout" | "update" | "help" | "doctor" | "auth" | "resume"
    )
}

fn extract_task_from_argv(argv: &[String]) -> Option<String> {
    if argv.is_empty() {
        return None;
    }
    // 找到 claude / codex 命令的位置（跳过 node、env 等包装器）。
    let mut start = None;
    let mut agent = "";
    for (idx, arg) in argv.iter().enumerate() {
        let base = basename(arg).to_ascii_lowercase();
        if matches!(base.as_str(), "claude" | "claude-code" | "codex") {
            start = Some(idx + 1);
            agent = if base == "codex" { "codex" } else { "claude" };
            break;
        }
        if idx == 0 && !is_wrapper(&base) {
            return None;
        }
    }
    let mut i = start?;
    let mut saw_double_dash = false;
    while i < argv.len() {
        let arg = argv[i].as_str();
        if !saw_double_dash {
            if arg == "--" {
                saw_double_dash = true;
                i += 1;
                continue;
            }
            if arg.starts_with('-') {
                // `--opt=val` 只占一个参数；独立的 `--opt` 且需要值时跳过下一项。
                if !arg.contains('=') && takes_value(arg) {
                    i += 2;
                } else {
                    i += 1;
                }
                continue;
            }
            if agent == "codex" && arg == "exec" {
                i += 1;
                continue;
            }
            if is_subcommand(arg) {
                return None;
            }
        }
        let trimmed = arg.trim();
        return (!trimmed.is_empty()).then(|| trimmed.to_owned());
    }
    None
}

/// 从启动参数中提取任务说明；目前仅对 `claude`、`codex` 识别，无法确定时返回 `None`。
#[must_use]
pub fn launch_task(term: &Terminal) -> Option<String> {
    if let Some(task) = extract_task_from_argv(&term.argv) {
        return Some(task);
    }
    // 当终端从 shell 启动时，再检查前台进程的 argv。
    let launched_shell = term
        .argv
        .first()
        .is_some_and(|head| is_shell(head));
    if launched_shell && let Some(fg) = &term.foreground {
        return extract_task_from_argv(&fg.argv);
    }
    None
}

/// 终端的任务描述：启动参数中的任务 → `status.title` → `title` → `status.msg` → 命令行。
#[must_use]
pub fn task(term: &Terminal) -> String {
    if let Some(t) = launch_task(term) {
        return t;
    }
    if let Some(t) = term
        .status
        .as_ref()
        .and_then(|s| s.title.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return t.to_owned();
    }
    let title = term.title.trim();
    if !title.is_empty() {
        return title.to_owned();
    }
    if let Some(m) = term
        .status
        .as_ref()
        .and_then(|s| s.msg.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return m.to_owned();
    }
    if let Some(fg) = &term.foreground
        && !fg.argv.is_empty()
    {
        return fg.argv.join(" ");
    }
    let joined = term.argv.join(" ");
    if !joined.is_empty() {
        return joined;
    }
    term.cwd.to_string_lossy().into_owned()
}

/// 从最近状态变更（缺省时为创建时间）至今经过的毫秒数。
#[must_use]
pub fn elapsed_ms(term: &Terminal, now_ms: u64) -> u64 {
    let since = term.status_ms.unwrap_or(term.created_ms);
    now_ms.saturating_sub(since)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Foreground, Status};
    use std::path::PathBuf;

    fn base_term() -> Terminal {
        Terminal {
            address: "t7".into(),
            parent: None,
            name: None,
            argv: vec!["/bin/zsh".into(), "-l".into()],
            cwd: PathBuf::from("/repo"),
            foreground: None,
            title: String::new(),
            reported: false,
            status: None,
            status_ms: None,
            created_ms: 1_000,
            live: true,
            exit_code: None,
            turn: 0,
        }
    }

    #[test]
    fn resolves_wrapper_node_to_claude_and_extracts_task() {
        let mut t = base_term();
        t.foreground = Some(Foreground {
            name: "node".into(),
            argv: vec![
                "node".into(),
                "/usr/local/bin/claude".into(),
                "--model".into(),
                "opus".into(),
                "fix wrap bug".into(),
            ],
            cwd: PathBuf::from("/repo"),
        });
        assert!(is_known_agent(&t));
        assert_eq!(kind(&t), "claude");
        assert_eq!(icon_kind(&t), Some("claude"));
        assert_eq!(name(&t), "claude t7");
        assert_eq!(task(&t), "fix wrap bug");
    }

    #[test]
    fn task_fallback_order_matches_spec() {
        let mut t = base_term();
        t.argv = vec!["claude".into(), "arg task".into()];
        t.title = "term title".into();
        t.status = Some(Status {
            app: Some("claude".into()),
            state: "working".into(),
            kind: None,
            title: Some("status title".into()),
            msg: Some("status msg".into()),
        });
        assert_eq!(task(&t), "arg task");

        t.argv = vec!["agy".into()];
        assert_eq!(task(&t), "status title");

        t.status.as_mut().unwrap().title = None;
        assert_eq!(task(&t), "term title");

        t.title.clear();
        assert_eq!(task(&t), "status msg");

        t.status.as_mut().unwrap().msg = None;
        assert_eq!(task(&t), "agy");
    }

    #[test]
    fn skips_ambiguous_subcommands_and_parses_codex_exec() {
        let mut t = base_term();
        t.argv = vec!["claude".into(), "mcp".into(), "list".into()];
        assert_eq!(launch_task(&t), None);

        t.argv = vec!["codex".into(), "--no-daemon".into(), "exec".into(), "run tests".into()];
        assert_eq!(launch_task(&t), Some("run tests".into()));
    }
}
