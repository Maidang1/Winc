//! 存放在 SQLite 数据库里的对话：OpenCode 的全部，以及 Antigravity 没有写进文件的部分。
//!
//! 数据库都以只读方式打开；正被 agent 写入时稍等片刻，仍然读不到就留到下一次。

use std::io;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use winc_config::Json;

use super::formats::{self, Step, StepKind};
use super::locate::{Candidate, same_dir};
use super::{ChatAgent, ChatItem, Session, ToolDetail, ToolState, one_line};

/// 最多读取最近的多少条消息。
const MAX_MESSAGES: usize = 400;

/// 从数据库读出的一项。
#[derive(Debug)]
pub(super) enum Entry {
    Message {
        id: String,
        timestamp_ms: Option<i64>,
    },
    Item(ChatItem),
    /// 前一项工具调用的明细。
    Detail(ToolDetail),
    Step(Step),
    Meta {
        model: Option<String>,
        tokens: Option<u64>,
    },
}

/// 读取的结果。
#[derive(Debug, Default)]
pub(super) struct Read {
    pub(super) entries: Vec<Entry>,
    /// 还有更早的内容没有读取。
    pub(super) truncated: bool,
}

/// 一个打开着的数据库。
#[derive(Debug)]
pub(super) struct Database {
    connection: Option<Connection>,
    /// 上次读取时的版本：别的连接写入后改变。
    version: Option<i64>,
}

fn open(path: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(Duration::from_millis(200))?;
    Ok(connection)
}

impl Database {
    /// 会话 `session` 的内容在数据库里时返回数据库，先不连接。
    pub(super) fn of(session: &Session) -> Option<Self> {
        (session.path.extension().is_some_and(|e| e == "db")).then_some(Self {
            connection: None,
            version: None,
        })
    }

    /// 上次读取之后有变化时重新读取会话，没有变化时返回 `None`。
    pub(super) fn poll(&mut self, session: &Session) -> io::Result<Option<Read>> {
        let read = self.read(session);
        if read.is_err() {
            // 下次重新连接：数据库可能被换掉了。
            self.connection = None;
            self.version = None;
        }
        read.map_err(io::Error::other)
    }

    fn read(&mut self, session: &Session) -> rusqlite::Result<Option<Read>> {
        let connection = match &self.connection {
            Some(connection) => connection,
            None => self.connection.insert(open(&session.path)?),
        };
        let version = connection.query_row("PRAGMA data_version", [], |row| row.get(0))?;
        if self.version == Some(version) {
            return Ok(None);
        }
        let read = if session.agent == ChatAgent::Antigravity {
            let steps = steps(connection, i64::MAX)?;
            Read {
                entries: steps.into_iter().map(Entry::Step).collect(),
                truncated: false,
            }
        } else {
            opencode(connection, &session.id)?
        };
        self.version = Some(version);
        Ok(Some(read))
    }
}

// ---- OpenCode ----

fn has_table(connection: &Connection, name: &str) -> rusqlite::Result<bool> {
    let sql = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1";
    Ok((connection.query_row(sql, [name], |_| Ok(())).optional()?).is_some())
}

/// 工作目录 `cwd` 中没有归档的会话，不含子 agent 的。
pub(super) fn opencode_sessions(db: &Path, cwd: &Path) -> Vec<Candidate> {
    let read = || -> rusqlite::Result<Vec<Candidate>> {
        let connection = open(db)?;
        let mut out: Vec<Candidate> = Vec::new();
        for table in ["session_v2", "session"] {
            if !has_table(&connection, table)? {
                continue;
            }
            let mut query = connection.prepare(&format!(
                "SELECT id, directory, title, time_created, time_updated FROM {table}
                 WHERE parent_id IS NULL AND time_archived IS NULL
                 ORDER BY time_updated DESC LIMIT 500"
            ))?;
            let rows = query.query_map([], |row| {
                let directory: Option<String> = row.get(1)?;
                let candidate = Candidate {
                    id: row.get(0)?,
                    path: db.to_owned(),
                    title: row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    began: row.get(3)?,
                    written: row.get(4)?,
                };
                Ok((directory.unwrap_or_default(), candidate))
            })?;
            for row in rows {
                let (directory, candidate) = row?;
                if same_dir(Path::new(&directory), cwd) && !out.iter().any(|c| c.id == candidate.id)
                {
                    out.push(candidate);
                }
            }
        }
        Ok(out)
    };
    read().unwrap_or_default()
}

fn text<'a>(json: &'a Json, key: &str) -> &'a str {
    json.get(key).and_then(Json::as_str).unwrap_or_default()
}

/// 一条消息：编号、类型和内容。
type Message = (String, String, Json, Option<i64>);

fn messages(
    connection: &Connection,
    sql: &str,
    session: &str,
) -> rusqlite::Result<(Vec<Message>, bool)> {
    let mut query = connection.prepare(sql)?;
    let limit = MAX_MESSAGES as i64 + 1;
    let rows = query.query_map(params![session, limit], |row| {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, Option<i64>>(3)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id, kind, data, created) = row?;
        let json = Json::parse(&data).unwrap_or(Json::Null);
        let timestamp_ms = created
            .or_else(|| super::extract_entry_timestamp(&json))
            .or_else(|| {
                json.get("time")?
                    .get("created")?
                    .as_number()
                    .map(|v| v as i64)
            });
        out.push((id, kind, json, timestamp_ms));
    }
    let truncated = out.len() > MAX_MESSAGES;
    out.truncate(MAX_MESSAGES);
    out.reverse();
    Ok((out, truncated))
}

fn opencode(connection: &Connection, session: &str) -> rusqlite::Result<Read> {
    // OpenCode 2 的表；升级后旧的会话仍然在 OpenCode 1 的表里。
    if has_table(connection, "session_message")? {
        let sql = if connection
            .prepare("SELECT time_created FROM session_message LIMIT 0")
            .is_ok()
        {
            "SELECT id, type, data, time_created FROM session_message WHERE session_id = ?1 ORDER BY seq DESC LIMIT ?2"
        } else {
            "SELECT id, type, data, NULL FROM session_message WHERE session_id = ?1 ORDER BY seq DESC LIMIT ?2"
        };
        let (messages, truncated) = messages(connection, sql, session)?;
        if !messages.is_empty() {
            let mut part = if has_table(connection, "session_part")? {
                Some(connection.prepare(
                    "SELECT type, data FROM session_part
                     WHERE session_id = ?1 AND message_id = ?2 ORDER BY ordinal",
                )?)
            } else {
                None
            };
            let mut entries = Vec::new();
            for (id, kind, data, timestamp_ms) in &messages {
                entries.push(Entry::Message {
                    id: id.clone(),
                    timestamp_ms: *timestamp_ms,
                });
                let mut parts = Vec::new();
                if let Some(part) = &mut part {
                    let rows = part.query_map([session, id], |row| {
                        Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
                    })?;
                    for row in rows {
                        let (kind, data) = row?;
                        if let Some(json) = Json::parse(&data) {
                            let own = text(&json, "type").to_owned();
                            let kind = if own.is_empty() { kind } else { Some(own) };
                            parts.push((kind.unwrap_or_default(), json));
                        }
                    }
                }
                for json in data
                    .get("content")
                    .and_then(Json::as_array)
                    .unwrap_or_default()
                {
                    parts.push((text(json, "type").to_owned(), json.clone()));
                }
                if matches!(kind.as_str(), "user" | "assistant") {
                    push_message(&mut entries, kind, data, &parts, true);
                }
            }
            return Ok(Read { entries, truncated });
        }
    }
    if !has_table(connection, "message")? || !has_table(connection, "part")? {
        return Ok(Read::default());
    }
    let sql = "SELECT id, '', data, time_created FROM message
               WHERE session_id = ?1 ORDER BY time_created DESC, id DESC LIMIT ?2";
    let (messages, truncated) = messages(connection, sql, session)?;
    let mut part = connection.prepare("SELECT data FROM part WHERE message_id = ?1 ORDER BY id")?;
    let mut entries = Vec::new();
    for (id, _, data, timestamp_ms) in &messages {
        entries.push(Entry::Message {
            id: id.clone(),
            timestamp_ms: *timestamp_ms,
        });
        let mut parts = Vec::new();
        for row in part.query_map([id], |row| row.get::<_, String>(0))? {
            if let Some(json) = Json::parse(&row?)
                && json.get("synthetic").and_then(Json::as_bool) != Some(true)
            {
                parts.push((text(&json, "type").to_owned(), json));
            }
        }
        push_message(&mut entries, text(data, "role"), data, &parts, false);
    }
    Ok(Read { entries, truncated })
}

fn push_message(
    entries: &mut Vec<Entry>,
    kind: &str,
    data: &Json,
    parts: &[(String, Json)],
    v2: bool,
) {
    if kind == "user" && v2 {
        push_user(entries, vec![text(data, "text")], data.get("files"));
        return;
    }
    if kind == "user" {
        let said = (parts.iter())
            .filter(|(kind, _)| kind == "text")
            .map(|(_, json)| text(json, "text"))
            .collect();
        let files: Vec<Json> = (parts.iter())
            .filter(|(kind, _)| kind == "file")
            .map(|(_, json)| json.clone())
            .collect();
        push_user(entries, said, Some(&Json::Array(files)));
    } else {
        push_assistant(entries, parts, data);
    }
}

impl super::Transcript {
    /// 远端只提供有界的消息数据，绝不打开远端返回的路径。
    pub(crate) fn read_remote_opencode(&mut self, row: &Json) -> Option<()> {
        let kind = text(row, "kind");
        if !matches!(kind, "assistant" | "user") {
            return None;
        }
        let parts = row
            .get("parts")?
            .as_array()?
            .iter()
            .map(|v| (text(v, "type").to_owned(), v.clone()))
            .collect::<Vec<_>>();
        let mut entries = Vec::new();
        push_message(
            &mut entries,
            kind,
            row.get("data")?,
            &parts,
            row.get("v2")?.as_bool()?,
        );
        for entry in entries {
            self.read_stored(entry);
        }
        Some(())
    }
}

fn push_user(entries: &mut Vec<Entry>, said: Vec<&str>, files: Option<&Json>) {
    let mut lines: Vec<String> = (said.into_iter())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    for file in files.and_then(Json::as_array).unwrap_or_default() {
        let name = ["filename", "name", "path"].map(|key| text(file, key));
        if let Some(name) = name.into_iter().find(|n| !n.is_empty()) {
            lines.push(format!("[{name}]"));
        }
    }
    if !lines.is_empty() {
        entries.push(Entry::Item(ChatItem::User(lines.join("\n"))));
    }
}

fn push_assistant(entries: &mut Vec<Entry>, parts: &[(String, Json)], message: &Json) {
    let model = [text(message, "modelID"), text(message, "model")]
        .into_iter()
        .find(|m| !m.is_empty())
        .map(str::to_owned);
    let tokens = message.get("tokens").and_then(|t| {
        let num = |obj: &Json, k: &str| {
            obj.get(k)
                .and_then(Json::as_number)
                .filter(|&v| v > 0.0)
                .map_or(0, |v| v as u64)
        };
        let cache = t
            .get("cache")
            .map_or(0, |c| num(c, "read") + num(c, "write"));
        let sum = num(t, "input") + cache;
        (sum > 0).then_some(sum)
    });
    if model.is_some() || tokens.is_some() {
        entries.push(Entry::Meta { model, tokens });
    }
    for (kind, json) in parts {
        match kind.as_str() {
            "reasoning" => {
                let thought = text(json, "text").trim();
                if !thought.is_empty() {
                    entries.push(Entry::Item(ChatItem::Thinking(thought.to_owned())));
                }
            }
            "text" => {
                let said = text(json, "text").trim();
                if !said.is_empty() {
                    entries.push(Entry::Item(ChatItem::Assistant(said.to_owned())));
                }
            }
            "tool" => {
                let Some(state) = json.get("state") else {
                    continue;
                };
                let name = [text(json, "tool"), text(json, "name")];
                let name = name.into_iter().find(|n| !n.is_empty()).unwrap_or("?");
                let input = state.get("input").unwrap_or(&Json::Null);
                let (name, detail) = formats::tool(name, input);
                let exit = (state.get("metadata")).and_then(|m| m.get("exit"));
                let exit = exit.and_then(Json::as_number);
                let mut described = ToolDetail::of_call(&name, input);
                described.set_output(text(state, "output"));
                described.exit_code = exit.map(|code| code as i64);
                let exit = exit.unwrap_or(0.0);
                let state = match text(state, "status") {
                    "completed" if exit == 0.0 => ToolState::Done,
                    "completed" | "error" => ToolState::Failed,
                    _ => ToolState::Running,
                };
                entries.push(Entry::Item(ChatItem::Tool {
                    name,
                    detail,
                    state,
                }));
                entries.push(Entry::Detail(described));
            }
            "compaction" => entries.push(Entry::Item(ChatItem::Compacted)),
            _ => {}
        }
    }
    let Some(error) = message.get("error").filter(|e| e.as_object().is_some()) else {
        return;
    };
    if text(error, "name") == "MessageAbortedError" {
        entries.push(Entry::Item(ChatItem::Interrupted));
        return;
    }
    let detail = error.get("data").map_or("", |data| text(data, "message"));
    let all = [detail, text(error, "message"), text(error, "name")];
    if let Some(error) = all.into_iter().find(|e| !e.is_empty()) {
        entries.push(Entry::Item(ChatItem::Error(one_line(error))));
    }
}

// ---- Antigravity ----

/// 会话 `session` 中第 `before` 步之前的步骤。
pub(super) fn antigravity_before(session: &Session, before: i64) -> Vec<Step> {
    // `<目录>/brain/<编号>/.system_generated/logs/transcript.jsonl`
    let root = session.path.ancestors().nth(5);
    let db = root.map(|root| {
        root.join("conversations")
            .join(format!("{}.db", session.id))
    });
    db.and_then(|db| steps(&open(&db).ok()?, before).ok())
        .unwrap_or_default()
}

fn steps(connection: &Connection, before: i64) -> rusqlite::Result<Vec<Step>> {
    let mut query = connection
        .prepare("SELECT idx, step_type, step_payload FROM steps WHERE idx < ?1 ORDER BY idx")?;
    let rows = query.query_map([before], |row| {
        Ok((row.get(0)?, row.get(1)?, row.get::<_, Option<Vec<u8>>>(2)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (index, kind, payload) = row?;
        if let Some(kind) = step_kind(kind, &payload.unwrap_or_default()) {
            out.push(Step { index, kind });
        }
    }
    Ok(out)
}

/// 一步的内容是 protobuf；字段的编号由实际数据得出，不认识的步骤返回 `None`。
fn step_kind(kind: i64, payload: &[u8]) -> Option<StepKind> {
    let string = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    Some(match kind {
        14 => {
            let input = field(payload, 19)?;
            let said = (field(input, 2))
                .filter(|s| !s.is_empty())
                .or_else(|| field(field(input, 3)?, 1))?;
            StepKind::User(formats::step_user(&string(said)))
        }
        15 => {
            let reply = field(payload, 20)?;
            let said = (field(reply, 1))
                .filter(|s| !s.is_empty())
                .or_else(|| field(reply, 8));
            let calls = (fields(reply).into_iter())
                .filter(|(number, _)| *number == 7)
                .filter_map(|(_, call)| {
                    let name = string(field(call, 2)?);
                    let args = field(call, 3).and_then(|a| Json::parse(&string(a)));
                    // 换成与文件里一样的写法：每个参数的值是写成文字的 JSON。
                    let args = args.as_ref().and_then(Json::as_object).map(|args| {
                        let quote = |v: &Json| Json::String(v.compact());
                        Json::object(args.iter().map(|(k, v)| (k.clone(), quote(v))))
                    });
                    Some(formats::step_tool(&name, &args.unwrap_or(Json::Null)))
                })
                .collect();
            StepKind::Reply {
                text: said.map(string).unwrap_or_default(),
                thinking: String::new(),
                calls,
                model: None,
                tokens: None,
            }
        }
        132 => StepKind::Result {
            failed: false,
            running: false,
            background: None,
            output: String::new(),
            exit_code: None,
        },
        17 => {
            let error = field(field(field(payload, 24)?, 3)?, 1)?;
            StepKind::Error(one_line(&string(error)))
        }
        _ => return None,
    })
}

/// 第一个编号为 `number` 的字段。
fn field(message: &[u8], number: u64) -> Option<&[u8]> {
    (fields(message).into_iter()).find_map(|(n, value)| (n == number).then_some(value))
}

/// protobuf 消息中带长度的字段（文字、嵌套的消息），按出现的顺序；遇到不完整的数据就停下。
fn fields(message: &[u8]) -> Vec<(u64, &[u8])> {
    fn varint(bytes: &mut &[u8]) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let (&b, rest) = bytes.split_first()?;
            *bytes = rest;
            value |= u64::from(b & 0x7f) << shift;
            if b < 0x80 {
                return Some(value);
            }
        }
        None
    }
    let mut out = Vec::new();
    let mut rest = message;
    while let Some(key) = varint(&mut rest) {
        let skip = match key % 8 {
            0 => varint(&mut rest).map(|_| 0),
            1 => Some(8),
            5 => Some(4),
            2 => varint(&mut rest).and_then(|n| usize::try_from(n).ok()),
            _ => None,
        };
        let Some((value, after)) = skip.and_then(|n| rest.split_at_checked(n)) else {
            break;
        };
        if key % 8 == 2 {
            out.push((key / 8, value));
        }
        rest = after;
    }
    out
}
