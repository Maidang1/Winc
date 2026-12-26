//! 判断终端里的 agent 正在哪个会话，并找到会话文件。
//!
//! Claude Code 按 pid 记下会话，可以直接对应。其余的依次看：进程打开着的会话文件、命令行里写明的
//! 会话编号，最后按工作目录和启动时间推断。推断的结果不唯一时返回 [`Found::Unsure`]：显示别人的
//! 对话比不显示更糟。

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use winc_config::Json;
use winc_config::files::canonicalize;

use super::process::{Proc, Procs};
use super::{ChatAgent, database};

/// `ps` 给出的启动时间只精确到秒，会话的开始时间允许早这么多。
const SLACK: i64 = 2_000;
/// agent 启动后这么久之内开始的会话，视为随它一起打开的。
const OPENED: i64 = 20_000;
/// 另一个会话比自己的晚写入这么久时，agent 可能已经换到那个会话。
const MOVED: i64 = 30_000;
/// 读取会话文件的第一行时最多读这么多：Codex 的第一行带有完整的系统提示。
const HEAD: u64 = 1 << 20;

/// 一个可以读取的会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// 哪种 agent 的会话，决定怎么解析。
    pub agent: ChatAgent,
    /// 会话编号。
    pub id: String,
    /// 会话文件或数据库。
    pub path: PathBuf,
}

/// 查找的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Found {
    /// 找到了会话。
    Session(Session),
    /// agent 在运行，但还没有会话内容（一条消息都没发过）。
    Fresh,
    /// agent 在运行，但同一目录里有几个同类的 agent，分不清哪个会话是它的。
    Unsure,
    /// 终端的前台不是这个 agent。
    Gone,
}

/// 终端里正在运行的程序。
#[derive(Debug, Clone, Default)]
pub struct Front {
    /// 前台进程号。
    pub pid: Option<u32>,
    /// 前台进程的工作目录。
    pub cwd: PathBuf,
    /// 终端标题。
    pub title: String,
}

/// 各 agent 存放会话的位置。
#[derive(Debug, Clone)]
pub struct Places {
    /// 用户主目录。
    pub home: PathBuf,
    /// Claude Code 可能使用的配置目录。
    pub claude: Vec<PathBuf>,
}

impl Places {
    /// 当前用户的位置；取不到主目录时为 `None`。
    #[must_use]
    pub fn current() -> Option<Self> {
        Some(Self {
            home: std::env::home_dir()?,
            claude: super::claude_config_dirs(),
        })
    }

    /// 查找 `front` 中的 `agent` 所在的会话。
    #[must_use]
    pub fn locate(&self, agent: ChatAgent, front: &Front) -> Found {
        let Some(pid) = front.pid else {
            return Found::Gone;
        };
        if agent == ChatAgent::Claude
            && let Some(found) = claude(&self.claude, pid, &front.cwd)
        {
            return found;
        }
        self.locate_in(agent, front, pid, &mut Procs::now())
    }

    fn locate_in(&self, agent: ChatAgent, front: &Front, pid: u32, procs: &mut Procs) -> Found {
        if agent == ChatAgent::Claude {
            // 只在 shell 里设置了 `CLAUDE_CONFIG_DIR` 时，Winc 自己的环境里没有它。
            return (procs.env(pid, "CLAUDE_CONFIG_DIR"))
                .and_then(|dir| claude(&[dir.into()], pid, &front.cwd))
                .unwrap_or(Found::Gone);
        }
        let tree = procs.tree(pid);
        let Some(main) = (tree.iter())
            .filter_map(|&pid| procs.get(pid))
            .find(|p| runs(agent, &p.command))
            .cloned()
        else {
            return Found::Gone;
        };
        // 其他地方的同类 agent；包装脚本和它启动的程序只算一个。
        let others: Vec<Proc> = (procs.list.iter())
            .filter(|p| !tree.contains(&p.pid) && runs(agent, &p.command))
            .filter(|p| !(procs.get(p.parent)).is_some_and(|up| runs(agent, &up.command)))
            .cloned()
            .collect();
        let mut pids = tree.clone();
        pids.extend(others.iter().map(|p| p.pid));
        procs.look(&pids);
        let open: Vec<PathBuf> = (tree.iter())
            .filter_map(|&pid| procs.files_of(pid))
            .flat_map(|f| f.open.iter().cloned())
            .collect();
        if agent == ChatAgent::Antigravity {
            return self.antigravity(&open);
        }
        let mine = Mine {
            command: &main.command,
            started: main.started,
            rivals: (others.iter())
                .filter(|p| {
                    // 查不到工作目录时按同一目录处理。
                    let cwd = procs.files_of(p.pid).and_then(|f| f.cwd.as_deref());
                    cwd.is_none_or(|cwd| same_dir(cwd, &front.cwd))
                })
                .map(|p| p.started)
                .collect(),
            // OpenCode 的全部会话共用 opencode.db，打开它不能证明正在用哪个会话。
            open: if agent == ChatAgent::OpenCode {
                &[]
            } else {
                &open
            },
        };
        let mut env = |name: &str| procs.env(main.pid, name).map(PathBuf::from);
        let list = match agent {
            ChatAgent::Codex => {
                let home = env("CODEX_HOME").unwrap_or_else(|| self.home.join(".codex"));
                codex(&home, &front.cwd, &mine)
            }
            ChatAgent::Pi | ChatAgent::Omp => {
                let own = if agent == ChatAgent::Pi {
                    ".pi"
                } else {
                    ".omp"
                };
                let dir =
                    env("PI_CODING_AGENT_DIR").unwrap_or_else(|| self.home.join(own).join("agent"));
                pi(&dir.join("sessions"), &front.cwd, &mine)
            }
            ChatAgent::Grok => {
                let home = env("GROK_HOME").unwrap_or_else(|| self.home.join(".grok"));
                grok(&home.join("sessions"), &front.cwd)
            }
            ChatAgent::OpenCode => {
                let data = env("XDG_DATA_HOME").unwrap_or_else(|| self.home.join(".local/share"));
                let db = data.join("opencode/opencode.db");
                let list = database::opencode_sessions(&db, &front.cwd);
                if let Some(c) = titled(&list, &front.title) {
                    return Found::Session(Session {
                        agent,
                        id: c.id.clone(),
                        path: c.path.clone(),
                    });
                }
                list
            }
            ChatAgent::Claude | ChatAgent::Antigravity => return Found::Gone,
        };
        match choose(&list, &mine) {
            Pick::One(c) => Found::Session(Session {
                agent,
                id: c.id.clone(),
                path: c.path.clone(),
            }),
            Pick::None => Found::Fresh,
            Pick::Unsure => Found::Unsure,
        }
    }

    /// Antigravity 运行时一直打开着 `presence/<会话编号>.lock`；换过会话时最后写入的是现在的。
    fn antigravity(&self, open: &[PathBuf]) -> Found {
        let lock = (open.iter())
            .filter(|p| p.extension().is_some_and(|e| e == "lock"))
            .filter(|p| p.parent().is_some_and(|d| d.ends_with("presence")))
            .max_by_key(|p| written(p));
        let session = lock.and_then(|lock| {
            let id = lock.file_stem()?.to_str()?.to_owned();
            if !super::valid_session(&id) {
                return None;
            }
            let root = lock.parent()?.parent()?;
            let logs = (root.join("brain").join(&id)).join(".system_generated/logs");
            // `transcript.jsonl` 会截短很长的内容，旁边的 `transcript_full.jsonl` 是完整的。
            let files = [
                logs.join("transcript_full.jsonl"),
                logs.join("transcript.jsonl"),
                root.join("conversations").join(format!("{id}.db")),
            ];
            let path = files.into_iter().find(|p| p.is_file())?;
            Some(Session {
                agent: ChatAgent::Antigravity,
                id,
                path,
            })
        });
        session.map_or(Found::Fresh, Found::Session)
    }
}

fn claude(dirs: &[PathBuf], pid: u32, cwd: &Path) -> Option<Found> {
    let id = super::claude_session(dirs, pid)?;
    Some(match super::claude_transcript(dirs, &id, cwd) {
        Some(path) => Found::Session(Session {
            agent: ChatAgent::Claude,
            id,
            path,
        }),
        None => Found::Fresh,
    })
}

/// 命令行 `command` 是不是在终端里运行的 `agent`。
fn runs(agent: ChatAgent, command: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().take(8).collect();
    let stem = |word: &str| {
        let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
        let base = base.trim_start_matches('.').to_ascii_lowercase();
        let end = [".exe", ".js", ".mjs", ".cjs", ".ts"];
        (end.iter().find_map(|e| base.strip_suffix(e)))
            .unwrap_or(&base)
            .to_owned()
    };
    // 可能经由 `node`、`bun` 运行：跳过它们和它们的选项。
    let Some(at) = words.iter().position(|word| {
        !word.starts_with('-') && !matches!(stem(word).as_str(), "node" | "bun" | "env")
    }) else {
        return false;
    };
    let program = stem(words[at]);
    if !agent.programs().contains(&program.as_str()) {
        return false;
    }
    // 不占用终端的用法：Codex 的后台服务、一次性执行等。
    let sub = (words[at + 1..].iter()).find(|word| !word.starts_with('-'));
    !sub.is_some_and(|sub| match agent {
        ChatAgent::Codex => {
            matches!(
                *sub,
                "app-server" | "exec" | "e" | "mcp" | "mcp-server" | "proto"
            )
        }
        ChatAgent::OpenCode => matches!(*sub, "serve" | "web" | "run" | "acp" | "mcp"),
        _ => false,
    })
}

/// 一个可能的会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Candidate {
    pub(super) id: String,
    pub(super) path: PathBuf,
    pub(super) title: String,
    /// 开始和最后写入的时刻，毫秒。
    pub(super) began: i64,
    pub(super) written: i64,
}

/// 终端里的 agent 进程。
struct Mine<'a> {
    command: &'a str,
    started: i64,
    /// 同一目录里其他同类 agent 的启动时刻。
    rivals: Vec<i64>,
    /// 打开着的文件。
    open: &'a [PathBuf],
}

impl Mine<'_> {
    /// 命令行里写明了会话 `id`，例如 `codex resume <id>`。
    fn names(&self, id: &str) -> bool {
        id.len() >= 12
            && self.command.split_whitespace().any(|arg| {
                arg == id
                    || arg
                        .split_once('=')
                        .is_some_and(|(flag, value)| flag.starts_with('-') && value == id)
                    || arg.ends_with(".jsonl")
                        && arg
                            .strip_suffix(".jsonl")
                            .is_some_and(|stem| stem.ends_with(id))
            })
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Pick<'a> {
    One(&'a Candidate),
    None,
    Unsure,
}

/// 从同一目录的会话 `list` 中选出 `mine` 的那个。
fn choose<'a>(list: &'a [Candidate], mine: &Mine<'_>) -> Pick<'a> {
    // 打开着的文件最可靠；换过会话时可能有几个，开始得最晚的是现在的。
    let open = (list.iter()).filter(|c| mine.open.contains(&c.path));
    if let Some(c) = open.max_by_key(|c| c.began) {
        return Pick::One(c);
    }
    // 即使没有其他存活的进程，也可能有刚退出的同目录会话写得更晚。
    let mut named = list.iter().filter(|c| mine.names(&c.id));
    if let Some(c) = named.next() {
        return if named.next().is_none() {
            Pick::One(c)
        } else {
            Pick::Unsure
        };
    }
    let start = mine.started - SLACK;
    let fits: Vec<&Candidate> = list.iter().filter(|c| c.written >= start).collect();
    if mine.rivals.is_empty() {
        let latest = fits.iter().max_by_key(|c| (c.written, c.began));
        return latest.copied().map_or(Pick::None, Pick::One);
    }
    // 会话在某个 agent 启动后不久开始，且只有它是那时启动的：就是它的。
    let with =
        |started: i64, c: &Candidate| (started - SLACK..=started + OPENED).contains(&c.began);
    let owned = |c: &Candidate| {
        c.began >= start
            && ((mine.rivals.iter()).all(|&r| c.began < r - SLACK)
                || with(mine.started, c) && !mine.rivals.iter().any(|&r| with(r, c)))
    };
    let theirs = |c: &Candidate| {
        !with(mine.started, c) && mine.rivals.iter().any(|&r| with(r, c))
            || c.began < start && mine.rivals.iter().any(|&r| r < c.began)
    };
    let own = fits.iter().filter(|c| owned(c)).max_by_key(|c| c.began);
    let mut unclear = fits.iter().filter(|c| !owned(c) && !theirs(c));
    match own {
        Some(own) if unclear.any(|c| c.written > own.written + MOVED) => Pick::Unsure,
        Some(own) => Pick::One(own),
        None if unclear.next().is_some() => Pick::Unsure,
        None => Pick::None,
    }
}

/// `OpenCode` 把会话标题写在终端标题里（`OC | 标题`，太长时截短）：返回唯一对得上的会话。
fn titled<'a>(list: &'a [Candidate], title: &str) -> Option<&'a Candidate> {
    let want = title.trim().strip_prefix("OC | ")?.trim();
    let cut = want.strip_suffix('…').or_else(|| want.strip_suffix("..."));
    let mut found = list.iter().filter(|c| match cut {
        Some(head) => !head.is_empty() && c.title.starts_with(head),
        None => !want.is_empty() && c.title.trim() == want,
    });
    found.next().filter(|_| found.next().is_none())
}

pub(super) fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || matches!((canonicalize(a), canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

fn written(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_millis() as i64)
}

/// `dir` 下 `depth` 层目录里的全部文件。
fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if depth > 0 {
            if entry.file_type().is_ok_and(|t| !t.is_file()) {
                walk(&path, depth - 1, out);
            }
        } else if path.extension().is_some_and(|e| e == "jsonl") {
            out.push(path);
        }
    }
}

/// 文件开头几行里第一个类型为 `kind` 的对象。
fn head(path: &Path, kind: &str) -> Option<Json> {
    let file = File::open(path).ok()?;
    let mut lines = BufReader::new(file.take(HEAD)).lines();
    (lines.by_ref().take(4).map_while(Result::ok))
        .filter_map(|line| Json::parse(&line))
        .find(|json| text(json, "type") == kind)
}

fn text<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or_default()
}

/// 可能属于 `mine` 的会话文件：启动后写过的，或命令行里写明的。
fn session_files(dir: &Path, depth: usize, mine: &Mine<'_>) -> Vec<(PathBuf, i64)> {
    let mut files = Vec::new();
    walk(dir, depth, &mut files);
    (files.into_iter())
        .map(|path| (written(&path), path))
        .filter(|(at, path)| {
            *at >= mine.started - SLACK
                || mine.open.contains(path)
                || (path.file_stem().and_then(|s| s.to_str())).is_some_and(|stem| {
                    // 文件名以会话编号（UUID）结尾。
                    let id = stem.len().checked_sub(36).and_then(|at| stem.get(at..));
                    id.is_some_and(|id| mine.names(id))
                })
        })
        .map(|(at, path)| (path, at))
        .collect()
}

/// Codex 的会话：`sessions/年/月/日/rollout-<时间>-<编号>.jsonl`，第一行是 `session_meta`。
fn codex(home: &Path, cwd: &Path, mine: &Mine<'_>) -> Vec<Candidate> {
    (session_files(&home.join("sessions"), 3, mine).into_iter())
        .filter_map(|(path, written)| {
            let json = head(&path, "session_meta")?;
            let meta = json.get("payload")?;
            // 审批、子 agent 等在对话之外另开的会话，以及 `codex exec`、IDE 插件开的会话。
            let side = (meta.get("source")).is_some_and(|s| s.as_object().is_some())
                || matches!(
                    text(meta, "thread_source"),
                    "subagent" | "guardian_review" | "memory_consolidation"
                );
            let by = text(meta, "originator");
            let tui = by.is_empty() || by.starts_with("codex-tui") || by == "codex_cli_rs";
            let open = mine.open.contains(&path);
            if side || text(meta, "source") == "exec" || !tui && !open {
                return None;
            }
            if !open
                && !mine.names(text(meta, "id"))
                && !same_dir(Path::new(text(meta, "cwd")), cwd)
            {
                return None;
            }
            Some(Candidate {
                id: text(meta, "id").to_owned(),
                title: String::new(),
                began: parse_time(text(meta, "timestamp"))?,
                written,
                path,
            })
        })
        .collect()
}

/// pi 和 omp 的会话：`sessions/<目录>/<时间>_<编号>.jsonl`，开头有一行 `session`。
fn pi(dir: &Path, cwd: &Path, mine: &Mine<'_>) -> Vec<Candidate> {
    (session_files(dir, 1, mine).into_iter())
        .filter_map(|(path, written)| {
            let json = head(&path, "session")?;
            let id = text(&json, "id").to_owned();
            if !same_dir(Path::new(text(&json, "cwd")), cwd) && !mine.names(&id) {
                return None;
            }
            Some(Candidate {
                id,
                title: String::new(),
                began: parse_time(text(&json, "timestamp"))?,
                written,
                path,
            })
        })
        .collect()
}

/// Grok Build 的会话：`sessions/<编码后的工作目录>/<编号>/chat_history.jsonl`。
fn grok(dir: &Path, cwd: &Path) -> Vec<Candidate> {
    (std::fs::read_dir(dir).into_iter().flatten().flatten())
        .filter(|e| {
            let name = e.file_name();
            name.to_str()
                .is_some_and(|n| same_dir(Path::new(&percent_decode(n)), cwd))
        })
        .flat_map(|e| std::fs::read_dir(e.path()).into_iter().flatten().flatten())
        .filter_map(|e| {
            let id = e.file_name().into_string().ok()?;
            let path = e.path().join("chat_history.jsonl");
            if !super::valid_session(&id) || !path.is_file() {
                return None;
            }
            let summary = std::fs::read_to_string(e.path().join("summary.json")).ok();
            let summary = summary.and_then(|s| Json::parse(&s));
            let began = summary.and_then(|s| parse_time(text(&s, "created_at")));
            Some(Candidate {
                id,
                title: String::new(),
                began: began.unwrap_or_default(),
                written: written(&path),
                path,
            })
        })
        .collect()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&b) = bytes.get(at) {
        let hex = (bytes.get(at + 1..at + 3))
            .filter(|_| b == b'%')
            .and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
        out.push(hex.unwrap_or(b));
        at += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `2026-12-25T01:02:03.456Z`（或带 `+08:00`）→ 毫秒时间戳。
fn parse_time(text: &str) -> Option<i64> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (y, m, d) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let clock = number(11..13)? * 3600 + number(14..16)? * 60 + number(17..19)?;
    let rest = text.get(19..)?;
    let digits = rest
        .strip_prefix('.')
        .map_or(0, |r| r.bytes().take_while(u8::is_ascii_digit).count());
    let millis = match digits {
        0 => 0,
        n => format!("{:0<3}", &rest[1..=n]).get(..3)?.parse().ok()?,
    };
    let zone = &rest[if digits > 0 { digits + 1 } else { 0 }..];
    let offset = match zone.as_bytes().first() {
        Some(sign @ (b'+' | b'-')) => {
            let part = |r: std::ops::Range<usize>| zone.get(r)?.parse::<i64>().ok();
            let seconds = part(1..3)? * 3600 + part(4..6).unwrap_or(0) * 60;
            if *sign == b'+' { seconds } else { -seconds }
        }
        _ => 0,
    };
    // 从公历日期算出距 1970-01-01 的天数；三月作为一年的开头，闰日落在年末。
    let year = if m <= 2 { y - 1 } else { y };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let days = era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468;
    Some((days * 86_400 + clock - offset) * 1000 + millis)
}

#[cfg(test)]
#[path = "locate_tests.rs"]
mod tests;
