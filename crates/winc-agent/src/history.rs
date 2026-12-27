//! 本机历史索引只存会话定位信息。正文始终读自 agent 自己的会话文件。
use crate::rewind::{self, ForkedSession};
use crate::transcript::{ChatAgent, ChatItem, ItemMeta, Session, Transcript};
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

/// 终端地址会复用，只有创建时间也匹配时才能从退出的节点反查会话。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    /// agent 的稳定编号和原始文件。
    pub session: Session,
    /// 本机工作目录。
    pub cwd: PathBuf,
    /// 最近一次看到该会话的本机地址。
    pub address: String,
    /// 对应终端的创建时间。
    pub created_ms: u64,
    /// 用户显式归档的标记。
    pub archived: bool,
}

/// 各窗口各自打开，使用 SQLite 事务避免并发写入互相覆盖。
pub struct Index(Connection);

impl Index {
    /// 打开独立于编辑器状态的索引。
    ///
    /// # Errors
    /// 数据目录或数据库不可写时返回错误。
    pub fn open(root: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let db = Connection::open(root.join("agent-history.sqlite3")).map_err(|e| e.to_string())?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS sessions (
            agent TEXT NOT NULL, sid TEXT NOT NULL, path TEXT NOT NULL, cwd TEXT NOT NULL,
            address TEXT NOT NULL, created INTEGER NOT NULL, archived INTEGER NOT NULL,
            seen INTEGER NOT NULL, PRIMARY KEY(agent,sid,path,cwd)
        )",
        )
        .map_err(|e| e.to_string())?;
        Ok(Self(db))
    }

    /// 重复看到已归档会话时保留标记，按最近打开的顺序排列。
    ///
    /// # Errors
    /// 无效的本机会话或写入失败时返回错误。
    pub fn remember(&self, record: &Record) -> Result<(), String> {
        let s = &record.session;
        if record.address.is_empty()
            || record.address.contains('/')
            || !record.cwd.is_absolute()
            || !s.path.is_absolute()
            || s.id.is_empty()
        {
            return Err("invalid local session".into());
        }
        self.0
            .execute(
                "INSERT INTO sessions VALUES (?1,?2,?3,?4,?5,?6,?7,
            (SELECT coalesce(max(seen),0)+1 FROM sessions))
            ON CONFLICT(agent,sid,path,cwd) DO UPDATE SET
            address=excluded.address, created=excluded.created,
            archived=max(archived,excluded.archived), seen=excluded.seen",
                params![
                    s.agent.programs()[0],
                    s.id,
                    s.path.to_str(),
                    record.cwd.to_str(),
                    record.address,
                    i64::try_from(record.created_ms).map_err(|_| "invalid creation time")?,
                    record.archived
                ],
            )
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// 列出定位信息，不打开任何会话文件。
    ///
    /// # Errors
    /// 数据库读取失败时返回错误。
    pub fn list(&self) -> Result<Vec<Record>, String> {
        let mut stmt = self
            .0
            .prepare(
                "SELECT agent,sid,path,cwd,address,created,archived
            FROM sessions ORDER BY seen DESC",
            )
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |r| {
            let program: String = r.get(0)?;
            Ok(Record {
                session: Session {
                    agent: ChatAgent::from_program(&program)
                        .ok_or(rusqlite::Error::InvalidQuery)?,
                    id: r.get(1)?,
                    path: PathBuf::from(r.get::<_, String>(2)?),
                },
                cwd: PathBuf::from(r.get::<_, String>(3)?),
                address: r.get(4)?,
                created_ms: r.get::<_, i64>(5)?.cast_unsigned(),
                archived: r.get(6)?,
            })
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
    }
}

/// 搜索和只读预览沿用聊天解析器，避免命中工具参数、系统指令等隐藏内容。
///
/// # Errors
/// 文件缺失或无法读取时返回错误。
pub fn read(session: &Session) -> Result<Transcript, String> {
    let mut transcript = Transcript::new(session.clone());
    if session.path.extension().is_some_and(|ext| ext == "db") {
        transcript.poll()
    } else {
        transcript.poll_tail(u64::MAX)
    }
    .map_err(|e| e.to_string())?;
    Ok(transcript)
}

/// 用户和助手可见的对话正文。
#[must_use]
pub fn body(item: &ChatItem) -> Option<&str> {
    match item {
        ChatItem::User(s) | ChatItem::Assistant(s) => Some(s),
        _ => None,
    }
}

/// 首次命中的原始字符位置。大小写转换可能扩展字符，不能直接沿用转换后的字节偏移。
#[must_use]
pub fn find(text: &str, lowercase_query: &str) -> Option<usize> {
    let folded = text.to_lowercase();
    let byte = folded.find(lowercase_query)?;
    let mut pos = 0;
    for (i, c) in text.char_indices() {
        if pos >= byte {
            return Some(i);
        }
        pos += c.to_lowercase().map(char::len_utf8).sum::<usize>();
    }
    Some(text.len())
}

/// 包含目标消息的非破坏性分叉。重新读取元数据和正文，拒绝用旧偏移截取已被替换的消息。
///
/// # Errors
/// 文件变化、格式不支持或分叉写入失败时返回错误。
pub fn branch(
    session: &Session,
    meta: &ItemMeta,
    item: &ChatItem,
) -> Result<ForkedSession, String> {
    let path = &session.path;
    if !rewind::supports_file_fork(session.agent)
        || body(item).is_none()
        || path.extension().is_none_or(|e| e != "jsonl")
    {
        return Err("unsupported session".into());
    }
    let end = meta.byte_end.ok_or("missing message offset")?;
    let transcript = read(session)?;
    if !transcript
        .item_metas()
        .iter()
        .zip(transcript.items())
        .any(|(m, i)| {
            m.byte_end == Some(end)
                && m.byte_offset == meta.byte_offset
                && m.id == meta.id
                && **i == *item
        })
    {
        return Err("message changed".into());
    }
    drop(transcript);
    match session.agent {
        ChatAgent::Claude => rewind::fork_claude(path, end),
        ChatAgent::Codex => rewind::fork_codex_prefix(path, end, false),
        ChatAgent::Pi | ChatAgent::Omp => {
            rewind::fork_pi_chain(path, meta.id.as_deref().ok_or("missing message id")?, true)
        }
        _ => Err("unsupported session".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("winc-history-{}-{name}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn record(&self, agent: ChatAgent) -> Record {
            Record {
                session: Session {
                    agent,
                    id: "stable-id".into(),
                    path: self.0.join("stable-id.jsonl"),
                },
                cwd: self.0.clone(),
                address: "t1".into(),
                created_ms: 7,
                archived: false,
            }
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn metadata_survives_reopen_without_reading_source() {
        let f = Fixture::new("index");
        let mut r = f.record(ChatAgent::Codex);
        let index = Index::open(&f.0).unwrap();
        index.remember(&r).unwrap();
        r.archived = true;
        index.remember(&r).unwrap();
        r.archived = false;
        index.remember(&r).unwrap();
        drop(index);
        let index = Index::open(&f.0).unwrap();
        r.archived = true;
        assert_eq!(index.list().unwrap(), [r.clone()]);
        r.address = "remote/t1".into();
        assert!(index.remember(&r).is_err());
        assert_eq!(find("İ中文AbC", "abc"), Some("İ中文".len()));
    }

    #[test]
    fn codex_branch_includes_user_turn_and_rejects_stale_message() {
        let f = Fixture::new("codex");
        let s = f.record(ChatAgent::Codex).session;
        let original = concat!(
            r#"{"type":"session_meta","payload":{"id":"stable-id"}}"#,
            "\n",
            r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"保留"}]}}"#,
            "\n",
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"later"}]}}"#,
            "\n"
        );
        fs::write(&s.path, original).unwrap();
        let t = read(&s).unwrap();
        let result = branch(&s, &t.item_metas()[0], &t.items()[0]).unwrap();
        let copy = fs::read_to_string(result.file).unwrap();
        assert!(
            copy.contains("保留")
                && copy.contains("task_started")
                && copy.contains(&result.session_id)
        );
        assert!(!copy.contains("later"));
        assert_eq!(fs::read_to_string(&s.path).unwrap(), original);
        fs::write(&s.path, original.replace("保留", "变更")).unwrap();
        assert!(branch(&s, &t.item_metas()[0], &t.items()[0]).is_err());
    }

    #[test]
    fn pi_branch_includes_assistant_but_not_siblings() {
        let f = Fixture::new("pi");
        let s = f.record(ChatAgent::Pi).session;
        fs::write(&s.path,concat!(
            r#"{"type":"session","id":"stable-id"}"#,"\n",
            r#"{"type":"message","id":"m1","message":{"role":"user","content":"first"}}"#,"\n",
            r#"{"type":"message","id":"m2","parentId":"m1","message":{"role":"user","content":"side"}}"#,"\n",
            r#"{"type":"message","id":"m3","parentId":"m1","message":{"role":"assistant","content":[{"type":"text","text":"reply"}]}}"#,"\n"
        )).unwrap();
        let t = read(&s).unwrap();
        let result = branch(
            &s,
            t.item_metas().last().unwrap(),
            t.items().last().unwrap(),
        )
        .unwrap();
        let copy = fs::read_to_string(result.file).unwrap();
        assert!(copy.contains("first") && copy.contains("reply") && !copy.contains("side"));
    }
}
