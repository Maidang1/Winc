//! 本机会话归档与检索。聊天菜单和全局面板共享结果和动作，不依赖仍在运行的终端。
use super::picker::{Action, Entry, Kind, Picker};
use super::{App, ChatItem, Focus, Found, Front, Places, RpcRequest, UserEvent};
use crate::app::NoticeKind;
use crate::app::workspace::picker::PickerMode;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use winc_agent::RunParams;
use winc_agent::history::{self, Index, Record};
use winc_agent::rewind::{build_resume_argv, supports_file_fork};
use winc_agent::transcript::{ChatAgent, Session};
use winc_i18n::t;

#[derive(Default)]
pub(crate) struct HistoryState {
    seen: std::collections::HashMap<String, Record>,
    rows: Vec<Entry>,
    pending: Option<Search>,
}

struct Search {
    address: String,
    query: String,
    results: mpsc::Receiver<Result<Vec<Entry>, String>>,
    _token: Arc<()>,
}

pub(crate) enum HistoryAction {
    Preview(Arc<Record>, String),
    Resume(Arc<Record>),
    Branch(Arc<Record>, String, u64),
}

fn local(path: &Path) -> bool {
    path.is_absolute() && !winc_backend::is_remote(path)
}
fn valid(r: &Record) -> bool {
    !r.address.is_empty() && !r.address.contains('/') && local(&r.cwd) && local(&r.session.path)
}
fn resumable(r: &Record) -> bool {
    supports_file_fork(r.session.agent)
        && r.session.path.extension().is_some_and(|s| s == "jsonl")
        && !r.session.id.is_empty()
        && !r.session.id.starts_with('-')
        && r.session
            .id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn entry(title: String, detail: String, action: HistoryAction) -> Entry {
    Entry {
        title,
        detail,
        id: String::new(),
        checked: false,
        action: Action::Archive(action),
    }
}

fn search(root: &Path, query: &str, alive: &std::sync::Weak<()>) -> Result<Vec<Entry>, String> {
    let mut rows = Vec::new();
    let q = query.trim().to_lowercase();
    let mut records = Index::open(root)?.list()?;
    records.sort_by_key(|r| !r.archived);
    for record in records.into_iter().filter(valid) {
        if alive.strong_count() == 0 {
            break;
        }
        let r = Arc::new(record);
        let session = &r.session;
        let label = format!(
            "{} · {} · {}",
            session.agent.label(),
            r.cwd.display(),
            session.id
        );
        let metadata = label.to_lowercase().contains(&q);
        let mut detail = String::new();
        let mut matched = false;
        let mut byte_end = None;
        if !q.is_empty() {
            if let Ok(transcript) = history::read(session) {
                for (item, meta) in transcript.items().iter().zip(transcript.item_metas()) {
                    let Some(body) = history::body(item) else {
                        continue;
                    };
                    if let Some(offset) = history::find(body, &q) {
                        let start = body[..offset]
                            .char_indices()
                            .rev()
                            .nth(15)
                            .map_or(0, |(i, _)| i);
                        detail = body[start..]
                            .chars()
                            .take(110)
                            .collect::<String>()
                            .replace(['\n', '\r'], " ");
                        matched = true;
                        byte_end = meta.byte_end;
                        break;
                    }
                }
            }
            if !matched && !metadata {
                continue;
            }
        }
        let title = if r.archived {
            t!("agents-history-archived")
        } else {
            t!("agents-history-preview")
        };
        let heading = format!(
            "{} · {} · {}",
            title,
            session.agent.label(),
            r.cwd.file_name().unwrap_or_default().to_string_lossy()
        );
        rows.push(entry(
            heading,
            if detail.is_empty() {
                label.clone()
            } else {
                detail
            },
            HistoryAction::Preview(r.clone(), if matched { q.clone() } else { String::new() }),
        ));
        if resumable(&r) && session.path.is_file() {
            rows.push(entry(
                t!("agents-history-resume").into(),
                label.clone(),
                HistoryAction::Resume(r.clone()),
            ));
            if let Some(end) = byte_end {
                rows.push(entry(
                    t!("agents-history-branch-hit").into(),
                    label,
                    HistoryAction::Branch(r, q.clone(), end),
                ));
            }
        }
    }
    Ok(rows)
}

struct Preview {
    text: String,
    line: usize,
    col: usize,
    len: usize,
}

fn preview(r: &Record, query: &str) -> Result<Preview, String> {
    let transcript = history::read(&r.session)?;
    let mut text = String::new();
    let mut anchor = None;
    for item in transcript.items() {
        let Some(body) = history::body(item) else {
            continue;
        };
        let role = if matches!(**item, ChatItem::User(_)) {
            t!("agents-history-user")
        } else {
            r.session.agent.label()
        };
        text.push_str(role);
        text.push('\n');
        if !query.is_empty()
            && anchor.is_none()
            && let Some(i) = history::find(body, query)
        {
            anchor = Some(text.len() + i);
        }
        text.push_str(body);
        text.push_str("\n\n");
    }
    if text.is_empty() || (!query.is_empty() && anchor.is_none()) {
        return Err(t!("agents-history-missing").into());
    }
    let prefix = &text[..anchor.unwrap_or(0)];
    let line = prefix.bytes().filter(|&b| b == b'\n').count();
    let col = prefix
        .rsplit('\n')
        .next()
        .unwrap_or_default()
        .chars()
        .count();
    Ok(Preview {
        text,
        line,
        col,
        len: query.chars().count(),
    })
}

impl App {
    fn history_root(&self) -> Option<PathBuf> {
        self.store
            .state_path
            .as_ref()?
            .parent()
            .filter(|p| local(p))
            .map(Path::to_owned)
    }

    fn history_record(&self, address: &str) -> Option<Record> {
        if address.contains('/') {
            return None;
        }
        let view = self.agents.chat.views.get(address)?;
        let process = view.target?;
        if self.chat_process(address) != Some(process) {
            return None;
        }
        let record = Record {
            session: Session {
                agent: process.agent,
                id: view.session_id.clone()?,
                path: view.session_path.clone()?,
            },
            address: address.into(),
            cwd: self.chat_cwd(address)?,
            created_ms: process.created_ms,
            archived: false,
        };
        valid(&record).then_some(record)
    }

    fn history_error(&mut self, error: String) {
        self.notify(NoticeKind::Error, t!("agents-history-error", error = error));
    }

    pub(crate) fn archive_agent(&mut self, address: &str) {
        if address.contains('/') || !self.agents_enabled() {
            self.notify(NoticeKind::Warning, t!("agents-history-local"));
            return;
        }
        let term = self.agents_hub().borrow().registry().get(address).cloned();
        let Some((root, term)) = self.history_root().zip(term) else {
            self.history_error(t!("agents-history-missing").into());
            return;
        };
        let current = self.history_record(address);
        let cwd = term
            .foreground
            .as_ref()
            .map_or_else(|| term.cwd.clone(), |fg| fg.cwd.clone());
        if !local(&cwd) {
            self.history_error(t!("agents-history-local").into());
            return;
        }
        self.file_work_in_background(
            Some(vec![]),
            move || {
                let index = Index::open(&root)?;
                let mut record = if let Some(record) = current {
                    record
                } else if term.live {
                    let agent = super::supported(&term).ok_or(t!("agents-history-missing"))?;
                    let front = Front {
                        pid: term.foreground.and_then(|p| p.pid),
                        cwd: cwd.clone(),
                        title: term.title,
                    };
                    let places = Places::current().ok_or(t!("agents-history-missing"))?;
                    let Found::Session(session) = places.locate(agent, &front) else {
                        return Err(t!("agents-history-missing").into());
                    };
                    Record {
                        session,
                        cwd,
                        address: term.address,
                        created_ms: term.created_ms,
                        archived: true,
                    }
                } else {
                    index
                        .list()?
                        .into_iter()
                        .find(|r| r.address == term.address && r.created_ms == term.created_ms)
                        .ok_or(t!("agents-history-missing"))?
                };
                if !valid(&record) || !record.session.path.is_file() {
                    return Err(t!("agents-history-missing").into());
                }
                record.archived = true;
                index.remember(&record)
            },
            |app, result| match result {
                Ok(()) => {
                    app.notify(NoticeKind::Done, t!("agents-history-saved"));
                }
                Err(e) => app.history_error(e),
            },
        );
    }

    pub(crate) fn open_agent_history(&mut self, address: &str) {
        if !self.agents_enabled() {
            return;
        }
        if !address.is_empty()
            && self.shown_chat().is_some_and(|(_, a)| a == address)
            && let Some(agent) = self.chat_agent(address)
            && let Some(view) = self.agents.chat.views.get_mut(address)
        {
            view.popup.close();
            let mut p = Picker::new(agent, Kind::Archive, vec![]);
            p.loading = true;
            view.picker = Some(p);
            self.set_focus(Focus::AgentChat);
            self.start_history_search(address.to_owned(), String::new());
            self.reset_blink();
            self.request_redraw();
        } else {
            self.open_name_list(|p| p.mode = PickerMode::AgentHistory);
        }
    }

    pub(crate) fn global_history_open(&self) -> bool {
        self.overlays.picker.open && matches!(self.overlays.picker.mode, PickerMode::AgentHistory)
    }

    pub(crate) fn global_history_row(&self, index: usize) -> Option<(&str, &str)> {
        let row = self.agents.chat.history.rows.get(index)?;
        Some((&row.title, &row.detail))
    }

    pub(in crate::app) fn refresh_global_history(&mut self) {
        self.overlays.picker.hits.clear();
        self.agents.chat.history.rows.clear();
        self.start_history_search(String::new(), self.overlays.picker.input.text().to_owned());
    }

    pub(in crate::app) fn accept_global_history(&mut self) {
        let p = &self.overlays.picker;
        let Some(&i) = p.hits.get(p.selected) else {
            return;
        };
        let rows = &mut self.agents.chat.history.rows;
        if i >= rows.len() {
            return;
        }
        let row = rows.swap_remove(i);
        rows.clear();
        self.close_picker();
        if let Action::Archive(action) = row.action {
            self.choose_agent_history("", action)
        }
    }

    fn start_history_search(&mut self, address: String, query: String) {
        let root = self.history_root();
        let (tx, results) = mpsc::channel();
        let token = Arc::new(());
        let alive = Arc::downgrade(&token);
        let proxy = self.link.proxy.clone();
        let q = query.clone();
        self.agents.chat.history.pending = Some(Search {
            address,
            query,
            results,
            _token: token,
        });
        winc_editor::background::spawn_blocking(move || {
            if !q.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            if alive.strong_count() == 0 {
                return;
            }
            let result = root
                .ok_or_else(|| t!("agents-history-missing").to_owned())
                .and_then(|p| search(&p, &q, &alive));
            if tx.send(result).is_ok()
                && let Some(proxy) = proxy
            {
                let _ = proxy.send_event(UserEvent::Agents);
            }
        });
    }

    pub(super) fn poll_agent_history(&mut self) {
        if let Some((_, a)) = self.shown_chat()
            && let Some(record) = self.history_record(&a)
            && self.agents.chat.history.seen.get(&a) != Some(&record)
            && let Some(root) = self.history_root()
        {
            self.agents
                .chat
                .history
                .seen
                .insert(a.clone(), record.clone());
            self.file_work_in_background(
                Some(vec![]),
                move || Index::open(&root)?.remember(&record),
                move |app, result| {
                    if let Err(e) = result {
                        app.history_error(e)
                    }
                },
            );
        }
        let global = self.global_history_open();
        if !global {
            self.agents.chat.history.rows.clear();
        }
        let chat = self.shown_chat().and_then(|(_, a)| {
            let p = self.agents.chat.views.get(&a)?.picker.as_ref()?;
            (p.kind == Kind::Archive && p.loading).then(|| (a, p.field.text().to_owned()))
        });
        if !global
            && let Some((address, q)) = &chat
            && self
                .agents
                .chat
                .history
                .pending
                .as_ref()
                .is_none_or(|s| s.address != *address || s.query != *q)
        {
            self.start_history_search(address.clone(), q.clone());
        }
        let Some(job) = self.agents.chat.history.pending.as_ref() else {
            return;
        };
        if global != job.address.is_empty() || (!global && chat.is_none()) {
            self.agents.chat.history.pending = None;
            return;
        }
        let result = match job.results.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(t!("agents-history-missing").into()),
        };
        let address = job.address.clone();
        self.agents.chat.history.pending = None;
        let rows = result.unwrap_or_else(|e| {
            self.history_error(e);
            vec![]
        });
        if global {
            self.overlays.picker.hits = (0..rows.len()).collect();
            self.agents.chat.history.rows = rows;
            self.relayout();
        } else if let Some(p) = self
            .agents
            .chat
            .views
            .get_mut(&address)
            .and_then(|v| v.picker.as_mut())
        {
            p.matches = (0..rows.len()).collect();
            p.rows = rows;
            p.loading = false;
        }
        self.request_redraw();
    }

    pub(super) fn choose_agent_history(&mut self, _address: &str, action: HistoryAction) {
        match action {
            HistoryAction::Preview(r, q) if valid(&r) => {
                let title = format!(
                    "{} · {} · {}",
                    t!("agents-history-preview"),
                    r.session.agent.label(),
                    r.session.id
                );
                self.file_work_in_background(
                    Some(vec![]),
                    move || preview(&r, &q),
                    move |app, result| match result {
                        Ok(p) => {
                            let id = app.editor.show_output_at(None, &title, &p.text);
                            if let Some(i) = app.editor.index_of(id) {
                                app.activate_tab(i)
                            }
                            app.jump_to(p.line, p.col, p.len);
                            app.request_redraw();
                        }
                        Err(e) => app.history_error(e),
                    },
                );
            }
            HistoryAction::Resume(r) if valid(&r) && resumable(&r) => {
                if let Some((addr, _)) = self.agents.chat.views.iter().find(|(addr, _)| {
                    self.history_record(addr)
                        .is_some_and(|v| v.session == r.session && v.cwd == r.cwd)
                }) {
                    self.open_agent(&addr.clone());
                    return;
                }
                let arg = if r.session.agent == ChatAgent::Pi {
                    r.session.path.to_string_lossy().into_owned()
                } else {
                    r.session.id.clone()
                };
                self.launch_history(&r, &arg);
            }
            HistoryAction::Branch(r, q, end) if valid(&r) && resumable(&r) => {
                self.fork_history(r, move |s| {
                    let t = history::read(s)?;
                    let (meta, item) = t
                        .item_metas()
                        .iter()
                        .zip(t.items())
                        .find(|(m, item)| {
                            m.byte_end == Some(end)
                                && history::body(item)
                                    .is_some_and(|text| history::find(text, &q).is_some())
                        })
                        .ok_or(t!("agents-history-missing"))?;
                    let meta = meta.clone();
                    let item = item.clone();
                    drop(t);
                    history::branch(s, &meta, &item)
                });
            }
            _ => self.history_error(t!("agents-history-missing").into()),
        }
    }

    pub(super) fn can_branch_chat(&self, address: &str, i: usize) -> bool {
        self.history_record(address).is_some_and(|r| resumable(&r))
            && self.agents.chat.views[address]
                .rows
                .get(i)
                .is_some_and(|row| {
                    row.meta.byte_end.is_some() && history::body(&row.item).is_some()
                })
    }

    pub(super) fn branch_chat(&mut self, address: &str, i: usize) {
        let Some(r) = self.history_record(address).filter(resumable) else {
            return;
        };
        let Some(row) = self.agents.chat.views[address].rows.get(i) else {
            return;
        };
        let item = row.item.clone();
        let meta = row.meta.clone();
        self.fork_history(Arc::new(r), move |s| history::branch(s, &meta, &item));
    }

    fn fork_history(
        &mut self,
        r: Arc<Record>,
        fork: impl FnOnce(&Session) -> Result<winc_agent::rewind::ForkedSession, String>
        + Send
        + 'static,
    ) {
        let session = r.session.clone();
        self.file_work_in_background(
            Some(vec![]),
            move || fork(&session),
            move |app, result| match result {
                Ok(forked) => app.launch_history(&r, &forked.resume_arg),
                Err(e) => app.history_error(e),
            },
        );
    }

    fn launch_history(&mut self, r: &Record, arg: &str) {
        if !self.agents_enabled() || !valid(r) || !resumable(r) {
            return;
        }
        if !r.cwd.is_dir() || !r.session.path.is_file() {
            self.history_error(t!("agents-history-missing").into());
            return;
        }
        self.ensure_agents_connected();
        let size = self.expected_agent_terminal_size();
        // 原始 argv 可能包含首次任务、凭据和绕过审批的选项，不将它们写入索引或重放。
        let req = RpcRequest::Run(RunParams {
            argv: build_resume_argv(r.session.agent, &[], arg),
            cwd: Some(r.cwd.clone()),
            on: None,
            size: Some((size.cols, size.rows)),
            name: None,
        });
        let pending = self.agents_hub().borrow_mut().request(self.link.key, req);
        if let Some(id) = pending {
            self.agents
                .pending_launches
                .insert(id, r.session.agent.label().into());
        } else {
            self.history_error(t!("agents-chat-disconnected").into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::snapshot::{agents::chat_app, blank_app};

    fn settle(app: &mut App) {
        let start = std::time::Instant::now();
        loop {
            app.poll_file_work();
            app.poll_agent_history();
            if app.agents.chat.history.pending.is_none() && !app.file_work_pending() {
                break;
            }
            assert!(start.elapsed().as_secs() < 8);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn archive_then_search_and_preview_after_all_terminals_exit() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("state.json");
        let mut app = chat_app(false, dir.path());
        app.store.state_path = Some(state.clone());
        assert!(app.can_branch_chat("t66", 0));
        assert!(!app.can_branch_chat("remote/t66", 0));
        app.archive_agent("t66");
        settle(&mut app);
        let index = Index::open(dir.path()).unwrap();
        let entries = index.list().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].archived);
        let mut other = entries[0].clone();
        other.session.id = "other".into();
        other.session.path = dir.path().join("other.jsonl");
        std::fs::write(
            &other.session.path,
            "{\"type\":\"user\",\"message\":{\"content\":\"unrelated\"}}\n",
        )
        .unwrap();
        index.remember(&other).unwrap();
        app.open_agent_history("t66");
        settle(&mut app);
        assert_eq!(
            app.shown_chat_view()
                .unwrap()
                .picker
                .as_ref()
                .unwrap()
                .rows
                .len(),
            4
        );
        drop(app);

        let mut app = blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.store.state_path = Some(state);
        assert!(app.shown_chat().is_none());
        app.open_agent_history("");
        assert!(app.global_history_open());
        app.overlays.picker.input.set_text("同步读取");
        app.picker_refresh();
        settle(&mut app);
        assert_eq!(app.overlays.picker.hits.len(), 3);
        assert!(app.global_history_row(0).unwrap().1.contains("同步读取"));
        app.picker_accept();
        settle(&mut app);
        let doc = app.editor.active().unwrap();
        assert!(doc.readonly);
        assert!(!doc.selection.is_empty());
        assert!(doc.title.as_ref().unwrap().contains("aaaa-1111"));
        assert!(!app.global_history_open());
    }
}
