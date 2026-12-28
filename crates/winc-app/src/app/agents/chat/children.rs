//! 子会话只读预览。读取任务归预览所有，不创建终端连接，也不接管输入焦点。
use super::*;
use std::path::Path;
use winc_agent::transcript::Session;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Child {
    Terminal(String, ChatProcess),
    File(Session, String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Action {
    Toggle,
    Next,
    Split,
}

#[derive(Default)]
pub(crate) struct Preview {
    choices: Vec<(Child, String)>,
    selected: Option<Child>,
    job: Option<Receiver<Vec<String>>>,
    next: Option<Instant>,
    pub(crate) lines: Vec<String>,
    pub(crate) wrapped: Vec<String>,
    pub(crate) wrap_key: Option<(f32, f32)>,
    pub(crate) bounds: Rect,
    pub(crate) scroll: f32,
    pub(crate) max_scroll: f32,
}

impl Preview {
    pub(crate) fn header(&self) -> Option<(String, bool, bool)> {
        let idx = self
            .selected
            .as_ref()
            .and_then(|id| self.choices.iter().position(|(c, _)| c == id));
        let (_, title) = self.choices.get(idx.unwrap_or_default())?;
        Some((
            format!(
                "{} {}/{} · {}",
                t!("agents-child-chat"),
                idx.unwrap_or_default() + 1,
                self.choices.len(),
                title
            ),
            self.choices.len() > 1,
            matches!(self.selected, Some(Child::Terminal(..))),
        ))
    }
    pub(crate) fn open(&self) -> bool {
        self.selected.is_some()
    }
    pub(super) fn open_task(&mut self, task: &winc_agent::transcript::BackgroundTask) {
        if !matches!(task.kind.as_str(), "Agent" | "Task") {
            return;
        }
        let id = task.id.strip_prefix("codex-agent:").unwrap_or(&task.id);
        if let Some((child, _)) = self
            .choices
            .iter()
            .find(|(c, _)| matches!(c,Child::File(_,key) if key==id))
        {
            self.select(Some(child.clone()));
        }
    }
    fn select(&mut self, child: Option<Child>) {
        self.selected = child;
        self.job = None;
        self.next = None;
        self.lines.clear();
        self.wrap_key = None;
        self.scroll = f32::MAX;
    }
    fn reconcile(&mut self, choices: Vec<(Child, String)>) -> bool {
        if choices == self.choices {
            return false;
        }
        if self
            .selected
            .as_ref()
            .is_some_and(|id| !choices.iter().any(|(c, _)| c == id))
        {
            self.select(None);
        }
        self.choices = choices;
        true
    }
}

fn file_session(parent: &Session, id: &str) -> Option<Session> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
    {
        return None;
    }
    let dir = parent.path.parent()?;
    let path = match parent.agent {
        ChatAgent::Claude => {
            let folder = parent.path.with_extension("");
            let children = folder.join("subagents");
            for path in [&folder, &children] {
                if !path.symlink_metadata().ok()?.is_dir() {
                    return None;
                }
            }
            children.join(format!("agent-{id}.jsonl"))
        }
        ChatAgent::Codex => {
            let suffix = format!("-{id}.jsonl");
            let mut paths = dir.read_dir().ok()?.flatten().filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(&suffix))
            });
            let p = paths.next()?.path();
            if paths.next().is_some() || p == parent.path {
                return None;
            }
            p
        }
        _ => return None,
    };
    if !path.symlink_metadata().ok()?.is_file() {
        return None;
    }
    if parent.agent == ChatAgent::Codex {
        use std::io::{BufRead, BufReader, Read};
        let line = BufReader::new(std::fs::File::open(&path).ok()?.take(1 << 20))
            .lines()
            .next()?
            .ok()?;
        let json = winc_config::Json::parse(&line)?;
        let meta = json.get("payload")?;
        let spawn = meta.get("source")?.get("subagent")?.get("thread_spawn")?;
        if meta.get("id")?.as_str()? != id || spawn.get("parent_thread_id")?.as_str()? != parent.id
        {
            return None;
        }
    }
    Some(Session {
        agent: parent.agent,
        id: id.into(),
        path,
    })
}

fn read(child: Child, front: Option<Front>, hc: Option<&Path>) -> Vec<String> {
    let session = match child {
        Child::File(parent, id) => file_session(&parent, &id),
        Child::Terminal(address, process) => {
            let Some(front) = front else {
                return Vec::new();
            };
            if !winc_agent::tree::is_local(&address) {
                let rows = remote::load(hc, address, process, &front, None)
                    .rows
                    .unwrap_or_default();
                return dialogue(rows.iter().map(|r| r.item.as_ref()));
            }
            match Places::current().map(|p| p.locate(process.agent, &front)) {
                Some(Found::Session(session)) => Some(session),
                _ => None,
            }
        }
    };
    let Some(session) = session else {
        return Vec::new();
    };
    let mut transcript = Transcript::new(session);
    if transcript.poll().is_err() {
        return Vec::new();
    }
    dialogue(transcript.items().iter().map(AsRef::as_ref))
}

fn dialogue<'a>(items: impl DoubleEndedIterator<Item = &'a ChatItem>) -> Vec<String> {
    let mut lines = Vec::new();
    for item in items.rev() {
        let (role, body) = match item {
            ChatItem::User(s) => ("›", s),
            ChatItem::Assistant(s) => ("◆", s),
            ChatItem::Error(s) => ("!", s),
            _ => continue,
        };
        for line in body.lines().rev().filter(|s| !s.trim().is_empty()) {
            lines.push(format!(
                "{role}  {}",
                line.chars().take(1024).collect::<String>()
            ));
            if lines.len() == 160 {
                break;
            }
        }
        if lines.len() == 160 {
            break;
        }
    }
    lines.reverse();
    lines
}

impl App {
    pub(super) fn press_child(&mut self, address: &str, action: Action) {
        let Some(v) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        let p = &mut v.children;
        if action == Action::Split {
            if let Some(Child::Terminal(addr, key)) = p.selected.clone()
                && self.chat_process(&addr) == Some(key)
            {
                self.split_agent(&addr);
            }
            return;
        }
        let current = p
            .choices
            .iter()
            .position(|(c, _)| Some(c) == p.selected.as_ref());
        let idx = match (action, current) {
            (Action::Toggle, Some(_)) => None,
            (_, Some(i)) => Some((i + 1) % p.choices.len()),
            _ => Some(0),
        };
        p.select(idx.and_then(|i| p.choices.get(i).map(|c| c.0.clone())));
        self.request_redraw();
    }

    pub(super) fn poll_child(&mut self, address: &str, now: Instant) -> Option<Instant> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let registry = hub.registry();
        let parent = registry.get(address)?;
        let view = self.agents.chat.views.get_mut(address)?;
        let p = &mut view.children;
        let mut choices: Vec<_> = registry
            .iter()
            .filter(|t| t.parent.as_deref() == Some(address) && t.created_ms >= parent.created_ms)
            .filter_map(|t| {
                Some((
                    Child::Terminal(t.address.clone(), ChatProcess::of(t)?),
                    winc_agent::describe::name(t),
                ))
            })
            .collect();
        choices.sort_by(|a, b| a.1.cmp(&b.1));
        if let (Some(key), Some(path), Some(id)) =
            (view.target, &view.session_path, &view.session_id)
        {
            for task in &view.tasks.background {
                if !matches!(task.kind.as_str(), "Agent" | "Task") {
                    continue;
                }
                let child = match key.agent {
                    ChatAgent::Codex => task.id.strip_prefix("codex-agent:"),
                    ChatAgent::Claude => Some(task.id.as_str()),
                    _ => None,
                };
                if let Some(child) = child {
                    choices.push((
                        Child::File(
                            Session {
                                agent: key.agent,
                                path: path.clone(),
                                id: id.clone(),
                            },
                            child.into(),
                        ),
                        task.title.clone(),
                    ));
                }
            }
        }
        let changed = p.reconcile(choices);
        let hc = hub.hc_path().map(PathBuf::from);
        let front = if let Some(Child::Terminal(addr, _)) = &p.selected {
            registry.get(addr).map(|t| Front {
                pid: t.foreground.as_ref().and_then(|f| f.pid),
                cwd: t.foreground.as_ref().map_or(&t.cwd, |f| &f.cwd).clone(),
                title: t.title.clone(),
            })
        } else {
            None
        };
        drop(hub);
        if changed {
            self.request_redraw();
        }
        let p = &mut self.agents.chat.views.get_mut(address)?.children;
        let child = p.selected.clone()?;
        if let Some(rx) = &p.job {
            let lines = match rx.try_recv() {
                Ok(data) => data,
                Err(TryRecvError::Empty) => return Some(now + POLL_BUSY),
                Err(_) => Vec::new(),
            };
            p.job = None;
            p.next = Some(now + POLL_IDLE);
            let lines = if lines.is_empty() {
                vec![t!("agents-child-empty").to_string()]
            } else {
                lines
            };
            if lines == p.lines {
                return p.next;
            }
            p.wrap_key = None;
            p.lines = lines;
            if p.scroll >= p.max_scroll - 1. {
                p.scroll = f32::MAX;
            }
            self.request_redraw();
            return Some(now + POLL_IDLE);
        }
        if let Some(at) = p.next
            && now < at
        {
            return Some(at);
        }
        let (tx, rx) = mpsc::channel();
        p.job = Some(rx);
        let proxy = self.link.proxy.clone();
        winc_editor::background::spawn_blocking(move || {
            let _ = tx.send(read(child, front, hc.as_deref()));
            if let Some(proxy) = proxy {
                let _ = proxy.send_event(UserEvent::Agents);
            }
        });
        Some(now + POLL_BUSY)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn child_preview_is_scoped_and_discards_late_results() {
        let tmp = tempfile::tempdir().unwrap();
        let parent = Session {
            agent: ChatAgent::Claude,
            id: "main".into(),
            path: tmp.path().join("main.jsonl"),
        };
        let dir = tmp.path().join("main/subagents");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("agent-a.jsonl"),
            concat!(
                r#"{"type":"user","message":{"content":"检查"}}"#,
                "\n",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"完成"}]}}"#,
                "\n"
            ),
        )
        .unwrap();
        assert!(file_session(&parent, "../main").is_none());
        let child = Child::File(parent, "a".into());
        assert_eq!(read(child.clone(), None, None), ["›  检查", "◆  完成"]);
        let mut p = Preview::default();
        p.reconcile(vec![(child.clone(), "A".into())]);
        p.select(Some(child));
        let (tx, rx) = mpsc::channel();
        p.job = Some(rx);
        p.reconcile(vec![]);
        assert!(!p.open() && tx.send(vec!["stale".into()]).is_err());
    }
}
