//! HC 远端聊天。远端路径只作为消息文本，永远不交给本机的会话定位、文件或数据库接口。

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use winc_config::Json;

use crate::transcript::{ChatAgent, ChatItem, Session, Transcript, TranscriptMeta};
use crate::{RpcRequest, Terminal};

/// 只接受明确的机器名与 HC 终端编号，不用可重名的标签。
fn machine(address: &str) -> Option<&str> {
    let (host, id) = address.split_once('/')?;
    let id = id.strip_prefix('t')?;
    (host.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && host
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        && !id.is_empty()
        && id.bytes().all(|c| c.is_ascii_alphanumeric()))
    .then_some(host)
}

/// 不采信残留的状态上报和旧启动命令，避免给已经退回 shell 的终端发送文本。
#[must_use]
pub fn supported(term: &Terminal) -> Option<ChatAgent> {
    machine(&term.address)?;
    let fg = term.foreground.as_ref()?;
    if !term.live || fg.pid.is_none_or(|pid| pid == 0) {
        return None;
    }
    let program = |s: &str| {
        let name = s.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        let stem = name
            .strip_suffix(".exe")
            .or_else(|| name.strip_suffix(".js"))
            .or_else(|| name.strip_suffix(".mjs"))
            .unwrap_or(&name);
        ChatAgent::from_program(stem)
    };
    let name = fg.name.rsplit('/').next()?;
    program(name).or_else(|| {
        if matches!(
            name,
            "node" | "nodejs" | "bun" | "deno" | "python" | "python3"
        ) {
            program(fg.argv.first()?).or_else(|| program(fg.argv.get(1)?))
        } else if name.is_empty() || name.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
            program(fg.argv.first()?)
        } else {
            None
        }
    })
}

/// 只允许显式文本与工具栏用到的命名按键，绝不将文本拼到 shell 命令。
#[must_use]
pub fn safe_action(address: &str, request: &RpcRequest) -> bool {
    machine(address).is_some()
        && match request {
            RpcRequest::Send { terminal, text } => {
                terminal == address && !text.is_empty() && safe_text(text)
            }
            RpcRequest::Keys { terminal, keys } => {
                terminal == address
                    && keys.len() == 1
                    && matches!(keys[0].as_str(), "esc" | "shift+tab")
            }
            _ => false,
        }
}

fn safe_text(text: &str) -> bool {
    text.chars()
        .all(|c| !c.is_control() || matches!(c, '\n' | '\t'))
}

/// 远端响应中不包含可用于本地 I/O 的会话定位信息。
pub enum Snapshot {
    /// 只读 JSONL 或 OpenCode 数据库快照。
    Conversation(Vec<Arc<ChatItem>>, TranscriptMeta, String),
    /// 无法精确定位时只显示终端的纯文本。
    Screen(String),
}

// HC exec 的 argv 模式。脚本固定，参数只有枚举与数字。-I -B -S 禁用用户模块、
// 字节码写入和 site 初始化。不按 cwd 或最新文件猜会话，不遍历无关会话的内容。
const QUERY: &str = r#"
import json, os, re, stat, sys
from pathlib import Path
kind, pid = sys.argv[1:]
home = Path.home()
proc = Path('/proc') / pid
paths = set()
if kind == 'claude':
    root = home / '.claude'
    marker = root / 'sessions' / (pid + '.json')
    if marker.is_symlink() or not marker.is_file(): sys.exit(1)
    with marker.open('rb') as f:
        sid = json.JSONDecoder().raw_decode(f.read(65536).decode().lstrip())[0]['sessionId']
    if not re.fullmatch('[a-zA-Z0-9_-]{8,128}', sid): sys.exit(1)
    for d in (root / 'projects').iterdir():
        if not d.is_symlink() and (d / (sid + '.jsonl')).is_file():
            paths.add(d / (sid + '.jsonl'))
else:
    for fd in (proc / 'fd').iterdir():
        try: p = Path(os.readlink(fd))
        except OSError: continue
        if not p.is_absolute(): continue
        if kind == 'codex' and p.match('sessions/*/*/*/rollout-*.jsonl'):
            paths.add(p)
        elif kind in ('pi','omp') and p.match('sessions/*/*.jsonl'):
            paths.add(p)
        elif kind == 'grok' and p.match('sessions/*/*/chat_history.jsonl'):
            paths.add(p)
        elif kind == 'antigravity' and p.match('presence/*.lock') and re.fullmatch('[a-zA-Z0-9_-]{8,128}', p.stem):
            logs = p.parent.parent / 'brain' / p.stem / '.system_generated/logs'
            for name in ('transcript_full.jsonl','transcript.jsonl'):
                if (logs / name).is_file():
                    paths.add(logs / name)
                    break
if len(paths) != 1: sys.exit(1)
path = paths.pop()
if path.is_symlink() or not path.is_file(): sys.exit(1)
with path.open('rb') as f:
    if not stat.S_ISREG(os.fstat(f.fileno()).st_mode): sys.exit(1)
    start = max(0, f.seek(0,2) - 524288)
    f.seek(start)
    data = f.read(524288)
    if start: data = data.partition(b'\n')[2]
    info = os.fstat(f.fileno())
    sys.stdout.buffer.write(('hc-session %d-%d' % (info.st_dev, info.st_ino)).encode() + bytes([10]))
    sys.stdout.buffer.write(data[:data.rfind(b'\n')+1])
"#;

// 同时限制慢链路和异常输出。超时只终止本机 hc 子进程，绝不 kill 目标终端。
pub(crate) fn run(command: &mut Command, seconds: u64, limit: u64) -> Option<String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout.take(limit + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= limit).then_some(bytes)
    });
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    String::from_utf8(reader.join().ok()??).ok()
}

fn parse(agent: ChatAgent, raw: &str) -> Option<Snapshot> {
    let (tag, raw) = raw.split_once('\n')?;
    if agent == ChatAgent::OpenCode {
        let sid = tag.strip_prefix("hc-opencode ")?;
        if !crate::transcript::catalog::opencode::shared_session(sid, &[]) {
            return None;
        }
        let mut transcript = Transcript::new(Session {
            agent,
            id: sid.to_owned(),
            path: Default::default(),
        });
        for line in raw.lines() {
            transcript.read_remote_opencode(&Json::parse(line)?)?;
        }
        let items = transcript.items();
        return (!items.is_empty()).then(|| {
            Snapshot::Conversation(
                items[items.len().saturating_sub(600)..].to_vec(),
                transcript.meta().clone(),
                sid.to_owned(),
            )
        });
    }
    let id = tag.strip_prefix("hc-session ")?;
    let (device, inode) = id.split_once('-')?;
    device.parse::<u64>().ok()?;
    inode.parse::<u64>().ok()?;
    let mut transcript = Transcript::new(Session {
        agent,
        id: String::new(),
        path: Default::default(),
    });
    for line in raw.lines() {
        if let Some(entry) = Json::parse(line) {
            transcript.read_entry(&entry);
        }
    }
    let items = transcript.items();
    (!items.is_empty()).then(|| {
        Snapshot::Conversation(
            items[items.len().saturating_sub(600)..].to_vec(),
            transcript.meta().clone(),
            id.to_owned(),
        )
    })
}

/// 只读。没有 Python、PID、唯一会话或可解析记录时退回 HC 屏幕，断线则返回 None。
#[must_use]
pub fn read(hc: &Path, address: &str, agent: ChatAgent, pid: Option<u32>) -> Option<Snapshot> {
    let host = machine(address)?;
    let query = if agent == ChatAgent::OpenCode {
        include_str!("remote_opencode.py")
    } else {
        QUERY
    };
    if let Some(pid) = pid.filter(|pid| *pid != 0)
        && let Some(raw) = run(
            Command::new(hc).args([
                "exec",
                "--on",
                host,
                "--timeout",
                "4",
                "--",
                "python3",
                "-I",
                "-B",
                "-S",
                "-c",
                query,
                agent.programs()[0],
                &pid.to_string(),
            ]),
            6,
            524288 + 128,
        )
        && let Some(snapshot) = parse(agent, &raw)
    {
        return Some(snapshot);
    }
    let mut text = run(
        Command::new(hc).args(["read", "--lines", "120", "--", address]),
        6,
        524288,
    )?;
    text.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    Some(Snapshot::Screen(text))
}

fn upload_token(raw: &str, size: u64) -> Option<String> {
    let json = Json::parse(raw)?;
    let path = json.get("path")?.as_str()?;
    if json.get("bytes")?.as_number()? != size as f64
        || !path.starts_with('/')
        || path.len() > 4096
        || path.split('/').any(|s| matches!(s, "." | ".."))
        || !path
            .chars()
            .all(|c| c.is_alphanumeric() || "/._- +()".contains(c))
    {
        return None;
    }
    Some(if path.contains([' ', '(', ')']) {
        format!("'{path}'")
    } else {
        path.to_owned()
    })
}

/// 上传明确选择的本机普通文件。远端返回值仅能作为经过校验的文本参数。
#[must_use]
pub fn upload(hc: &Path, address: &str, local: &Path) -> Option<String> {
    machine(address)?;
    if !local.is_absolute() {
        return None;
    }
    let meta = local.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
        return None;
    }
    let raw = run(
        Command::new(hc)
            .args(["put", "--json", "--", address])
            .arg(local),
        65,
        16384,
    )?;
    upload_token(&raw, meta.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Foreground;

    #[test]
    fn foreground_required_even_when_status_is_stale() {
        let mut term = crate::protocol::decode_terminal(&Json::parse(r#"{"address":"devbox/t1","argv":["claude"],"cwd":"/repo","state":"live","status":{"app":"claude","state":"working"}}"#).unwrap()).unwrap();
        assert!(supported(&term).is_none());
        for agent in ChatAgent::ALL {
            for &name in agent.programs() {
                term.foreground = Some(Foreground {
                    name: name.into(),
                    argv: vec![name.into()],
                    pid: Some(4242),
                    cwd: "/repo".into(),
                });
                assert_eq!(supported(&term), Some(agent));
            }
        }
        term.foreground.as_mut().unwrap().name = "zsh".into();
        assert!(supported(&term).is_none());
    }

    #[test]
    fn reject_control_characters_options_and_wrong_target() {
        let send = |terminal: &str, text: &str| RpcRequest::Send {
            terminal: terminal.into(),
            text: text.into(),
        };
        for bad in [
            "t1",
            "-a/t1",
            "box/t1;ls",
            "box/t1/t2",
            "box/--",
            "/t1",
            "box\n/t1",
        ] {
            assert!(!safe_action(bad, &send(bad, "x")));
        }
        assert!(!safe_action("box/t1", &send("box/t2", "x")));
        for bad in ["x\r", "\x1b[201~", "\x00", "\u{009b}"] {
            assert!(!safe_action("box/t1", &send("box/t1", bad)));
        }
        assert!(safe_action("box/t1b", &send("box/t1b", "x\n$(echo foo)")));
    }

    #[test]
    fn only_verified_remote_upload_paths_are_tokens() {
        assert_eq!(
            upload_token(r#"{"bytes":2,"path":"/tmp/ab 1.png"}"#, 2).as_deref(),
            Some("'/tmp/ab 1.png'")
        );
        for raw in [
            r#"{"bytes":2,"path":"/tmp/ab\n/send"}"#,
            r#"{"bytes":2,"path":"/tmp/$(cmd)"}"#,
            r#"{"bytes":3,"path":"/tmp/img"}"#,
            r#"{"bytes":2,"path":"../relative"}"#,
        ] {
            assert!(upload_token(raw, 2).is_none());
        }
    }

    #[test]
    fn parses_remote_entries_in_memory() {
        for (agent, raw) in [
            (
                ChatAgent::Claude,
                r#"{"type":"user","message":{"content":"你好"}}"#,
            ),
            (
                ChatAgent::Codex,
                r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"你好"}]}}"#,
            ),
        ] {
            let Some(Snapshot::Conversation(items, _, id)) =
                parse(agent, &format!("hc-session 1-22\n{raw}"))
            else {
                panic!("missing {agent:?}")
            };
            assert_eq!(id, "1-22");
            assert_eq!(items[0].as_ref(), &ChatItem::User("你好".into()));
        }
        assert!(parse(ChatAgent::Claude, "bad json").is_none());
    }
}

#[cfg(all(test, unix))]
#[test]
fn fake_hc_routes_queries_and_uploads_without_shell_expansion() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("winc-remote-chat-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let hc = root.join("test hc");
    let local = root.join("a $(false).png");
    std::fs::write(&local, "abc").unwrap();
    std::fs::write(
        &hc,
        r#"#!/bin/sh
case "$1" in
exec)
    test "$2 $3 $4 $5 $6 $7 $8 $9" = "--on box --timeout 4 -- python3 -I -B" || exit 1
    test "${13} ${14}" = "claude 4242" || exit 1
    echo 'hc-session 1-22'
    echo '{"type":"user","message":{"content":"from transcript"}}'
    ;;
read)
    test "$2 $3 $4 $5" = "--lines 120 -- box/t1" || exit 1
    printf '\033screen\n'
    ;;
put)
    test "$2 $3 $4" = "--json -- box/t1" || exit 1
    test "${5##*/}" = 'a $(false).png' || exit 1
    echo '{"path":"/tmp/upload.png","bytes":3}'
    ;;
*) exit 1 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&hc, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(
        read(&hc, "box/t1", ChatAgent::Claude, Some(4242)),
        Some(Snapshot::Conversation(_, _, _))
    ));
    assert!(
        matches!(read(&hc,"box/t1",ChatAgent::Claude,Some(2)),Some(Snapshot::Screen(s)) if s=="screen\n")
    );
    assert_eq!(
        upload(&hc, "box/t1", &local).as_deref(),
        Some("/tmp/upload.png")
    );
    std::fs::remove_file(hc).unwrap();
    std::fs::remove_file(local).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[cfg(all(test, unix))]
#[test]
fn opencode_v1_v2_snapshots_require_an_explicit_matching_session() {
    // Run the actual remote script against synthetic /proc and SQLite fixtures only.
    let script = include_str!("remote_opencode.py")
        .split_once("if __name__")
        .unwrap()
        .0
        .to_owned()
        + r#"
import tempfile
from contextlib import redirect_stdout
from io import StringIO
with tempfile.TemporaryDirectory() as td:
    proc = Path(td).resolve()
    (proc / "cwd").mkdir()
    cmd = proc / "cmdline"
    db = proc / "opencode.db"
    con = sqlite3.connect(db)
    for table in ("session","session_v2"):
        con.execute("CREATE TABLE " + table + "(id,directory,parent_id,time_archived)")
        con.execute("INSERT INTO "+table+" VALUES(?,?,NULL,NULL)",("ses_1" if table=="session" else "ses_2",str(proc / "cwd")))
    con.executescript("""
        CREATE TABLE session_message(id,session_id,seq,type,data);
        INSERT INTO session_message VALUES('a','ses_2',1,'user','{"text":"hello"}');
        INSERT INTO session_message VALUES('b','ses_2',2,'assistant','{"modelID":"x","content":[{"type":"reasoning","text":"plan"},{"type":"text","text":"yes"}]}');
        INSERT INTO session_message VALUES('c','ses_other',3,'user','{"text":"unrelated"}');
        CREATE TABLE message(id,session_id,time_created,data);
        CREATE TABLE part(id,message_id,data);
        INSERT INTO message VALUES('v1','ses_1',1,'{"role":"user"}');
        INSERT INTO part VALUES(1,'v1','{"type":"text","text":"legacy"}');
        INSERT INTO part VALUES(2,'v1','{"type":"text","text":"hidden","synthetic":true}');
    """)
    for args in ([], ["--session=ses_2","--fork"], ["--fork", "-s", "ses_1"], ["-s","ses_missing"], ["-s","ses_2","--standalone"], ["--session=ses_2","-s","ses_1"]):
        cmd.write_bytes(("\0".join(["opencode"]+args)+"\0").encode())
        sink=StringIO()
        with redirect_stdout(sink): snapshot(proc,db)
        assert not sink.getvalue()
    cmd.write_bytes(b"opencode\0-s\0ses_1\0")
    sink=StringIO()
    with redirect_stdout(sink): snapshot(proc,db)
    assert 'legacy' in sink.getvalue() and 'hidden' not in sink.getvalue()
    cmd.write_bytes(b"opencode\0--session=ses_2\0")
    snapshot(proc,db)
"#;
    let output = Command::new("python3")
        .args(["-I", "-B", "-S", "-c", &script])
        .output();
    if output
        .as_ref()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return;
    }
    let output = output.unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let raw = String::from_utf8(output.stdout).unwrap();
    let Some(Snapshot::Conversation(items, meta, id)) = parse(ChatAgent::OpenCode, &raw) else {
        panic!("not a conversation")
    };
    assert_eq!(id, "ses_2");
    assert_eq!(meta.model.as_deref(), Some("x"));
    assert_eq!(items.len(), 3);
    assert_eq!(*items[0], ChatItem::User("hello".into()));
    assert_eq!(*items[1], ChatItem::Thinking("plan".into()));
    assert_eq!(*items[2], ChatItem::Assistant("yes".into()));
    assert!(parse(ChatAgent::OpenCode, &raw.replace("ses_2", "../x")).is_none());
}
