//! 回退事务。后台工作通过任务独占的通道返回，RPC 应答只推进对应的等待阶段。
//! 文件分叉先验证新进程与会话，再写工作区，最后才允许关闭原终端。
use super::*;

const TICK: Duration = Duration::from_millis(120);
const WAIT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Run,
    Escape,
    Interrupt,
    InterruptAgain,
    WaitShell,
    Resume,
    Clear,
    Command,
    ReadList,
    Up,
    Verify,
    Confirm,
    FinishClear,
    SendEdit,
}

// 只有 Run / Resume 已经交给 hc 时，CLI 才可能开始使用新文件。
// 在此之前取消、超时或关闭窗口都由持有者清理，包括后台尚未返回的结果。
struct PendingFork {
    session: ForkedSession,
    launched: bool,
}

impl Drop for PendingFork {
    fn drop(&mut self) {
        if !self.launched {
            remove_local_fork(&self.session.file);
        }
    }
}

enum Prepared {
    Fork(PendingFork),
    Safety(String),
}

enum Stage {
    Preparing(Receiver<Result<Prepared, String>>),
    Act(Action),
    Waiting(RequestId, Action),
    Locate,
    Checking(ChatProcess, Receiver<bool>),
    Restoring(Receiver<Result<RestoreResult, String>>, Option<String>),
    Done,
}

pub(in crate::app::agents) struct ActiveRewindJob {
    source: String,
    original: ChatProcess,
    destination: String,
    created_ms: u64,
    source_session: String,
    expected_session: String,
    verified: Option<ChatProcess>,
    cwd: PathBuf,
    mode: RewindMode,
    text: String,
    steps: usize,
    remaining_users: usize,
    edit_payload: Option<String>,
    restore_tree: Option<String>,
    // Antigravity 自己会改文件。确认后即使后续 RPC 失败也要恢复安全副本。
    protect_code: bool,
    fork: Option<PendingFork>,
    argv: Vec<String>,
    files: Option<usize>,
    stage: Stage,
    next: Instant,
    deadline: Instant,
}

fn background<T: Send + 'static>(task: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
    let (tx, rx) = mpsc::channel();
    winc_editor::background::spawn_blocking(move || {
        let _ = tx.send(task());
    });
    rx
}

fn payload(view: &ChatView, cwd: &std::path::Path) -> String {
    super::super::composer::format_outgoing_payload(
        view.field.text(),
        &view.cites,
        &view.attachments,
        Some(cwd),
    )
}

fn receive<T>(rx: &Receiver<T>) -> Result<Option<T>, String> {
    match rx.try_recv() {
        Ok(result) => Ok(Some(result)),
        Err(TryRecvError::Empty) => Ok(None),
        Err(TryRecvError::Disconnected) => Err("rewind worker stopped".into()),
    }
}

impl App {
    pub(super) fn begin_rewind(
        &mut self,
        address: String,
        point: RewindPoint,
        mode: RewindMode,
        edit: bool,
    ) {
        if self.agents.chat.active_job.is_some() {
            return;
        }
        match ActiveRewindJob::start(self, address, point, mode, edit) {
            Ok(job) => {
                if let Some(d) = &mut self.agents.chat.rewind_dialog {
                    d.running = true;
                    d.error = None;
                }
                self.agents.chat.active_job = Some(job);
                self.request_redraw();
            }
            Err(error) => self.rewind_error(error),
        }
    }

    pub(super) fn rewind_error(&mut self, error: String) {
        if let Some(d) = self.agents.chat.rewind_dialog.as_mut() {
            d.running = false;
            d.error = Some(error);
        } else {
            self.notify(NoticeKind::Error, error);
        }
        self.request_redraw();
    }

    pub(in crate::app::agents::chat) fn drive_active_rewind(
        &mut self,
        now: Instant,
    ) -> Option<Instant> {
        let mut job = self.agents.chat.active_job.take()?;
        if now >= job.next {
            job.next = now + TICK;
            if let Err(error) = job.advance(self, now) {
                self.abort_rewind(job, error);
                return self.agents.chat.active_job.as_ref().map(|job| job.next);
            }
        }
        if matches!(job.stage, Stage::Done) {
            if job.mode != RewindMode::Code
                && (job.verified.is_none() || self.chat_process(&job.destination) != job.verified)
            {
                self.rewind_error(t!("agents-chat-no-session").to_owned());
                return None;
            }
            job.commit(self);
            return None;
        }
        let next = job.next;
        self.agents.chat.active_job = Some(job);
        Some(next)
    }

    pub(in crate::app::agents::chat) fn receive_rewind_action_response(
        &mut self,
        id: RequestId,
        result: &Result<RpcResponse, String>,
    ) -> bool {
        let Some(mut job) = self.agents.chat.active_job.take() else {
            return false;
        };
        let Stage::Waiting(pending, action) = job.stage else {
            self.agents.chat.active_job = Some(job);
            return false;
        };
        if pending != id {
            self.agents.chat.active_job = Some(job);
            return false;
        }
        match job.ack(action, result) {
            Ok(()) => {
                self.agents.chat.active_job = Some(job);
                self.request_redraw();
            }
            Err(error) => {
                if action == Action::Verify && self.chat_process(&job.source) == Some(job.original)
                {
                    let _ = self.agents_hub().borrow_mut().request(
                        self.link.key,
                        RpcRequest::Keys {
                            terminal: job.source.clone(),
                            keys: vec!["escape".to_owned()],
                        },
                    );
                }
                self.abort_rewind(job, error);
            }
        }
        true
    }

    pub(in crate::app::agents::chat) fn disconnect_rewind(&mut self) {
        let Some(mut job) = self.agents.chat.active_job.take() else {
            return;
        };
        let error = "disconnected during rewind";
        // 已确认的对话回退仍需恢复工作区。保留正在执行的本地恢复，
        // 但不得在重连后继续发送消息或关闭旧终端。
        if let Stage::Restoring(_, failure) = &mut job.stage {
            if job.mode != RewindMode::Code {
                failure.get_or_insert_with(|| error.to_owned());
            }
            self.agents.chat.active_job = Some(job);
        } else if job.protect_code {
            self.abort_rewind(job, error.to_owned());
        }
    }

    fn abort_rewind(&mut self, mut job: ActiveRewindJob, error: String) {
        if job.protect_code {
            match job.restore(self, Some(error.clone())) {
                Ok(()) => {
                    self.agents.chat.active_job = Some(job);
                    self.request_redraw();
                    return;
                }
                Err(e) => return self.rewind_error(format!("{error}. {e}")),
            }
        }
        self.rewind_error(error);
    }
}

impl ActiveRewindJob {
    pub(in crate::app::agents::chat) fn owns(&self, address: &str) -> bool {
        address == self.source || address == self.destination
    }

    fn start(
        app: &App,
        source: String,
        point: RewindPoint,
        mode: RewindMode,
        edit: bool,
    ) -> Result<Self, String> {
        let missing = || t!("agents-chat-no-session").to_owned();
        let original = app.chat_process(&source).ok_or_else(missing)?;
        let view = app.agents.chat.views.get(&source).ok_or_else(missing)?;
        let agent = original.agent;
        let cwd = app.chat_cwd(&source).ok_or_else(missing)?;
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let term = hub.registry().get(&source).ok_or_else(missing)?;
        if matches!(term.state(), State::Working | State::Blocked(_))
            || view
                .outgoing
                .iter()
                .any(|o| !matches!(o.stage, super::super::Stage::Sent(_)))
        {
            return Err(t!("agents-chat-rewind-busy-agent", name = agent.label()));
        }
        if view.target != Some(original) {
            return Err(missing());
        }
        let expected_session = view.session_id.clone().ok_or_else(missing)?;
        // 消息列表可能已截断或重排，提交时重新按会话内的消息 ID 找偏移。
        let (row_index, row) = view
            .rows
            .iter()
            .enumerate()
            .find(|(i, r)| {
                r.meta
                    .id
                    .as_ref()
                    .map_or_else(|| point.id == format!("row-{i}"), |id| id == &point.id)
                    && matches!(&*r.item, ChatItem::User(text) if text == &point.text)
            })
            .ok_or_else(missing)?;
        let remaining_users = view.rows[..row_index]
            .iter()
            .filter(|r| matches!(&*r.item, ChatItem::User(_)))
            .count();
        let now = Instant::now();
        let mut job = Self {
            destination: source.clone(),
            source,
            original,
            created_ms: original.created_ms,
            source_session: expected_session.clone(),
            expected_session,
            verified: None,
            mode,
            text: point.text,
            remaining_users,
            steps: view.user_count() - remaining_users,
            edit_payload: edit.then(|| payload(view, &cwd)),
            restore_tree: point.checkpoint_tree,
            protect_code: false,
            cwd: cwd.clone(),
            fork: None,
            argv: Vec::new(),
            files: None,
            stage: Stage::Done,
            next: now,
            deadline: now + WAIT,
        };
        let store = hub.checkpoints();
        drop(hub);
        if mode == RewindMode::Code {
            job.restore(app, None)?;
        } else if agent == ChatAgent::Antigravity {
            if mode == RewindMode::Conversation {
                let store =
                    store.ok_or_else(|| t!("agents-chat-rewind-no-checkpoint").to_owned())?;
                job.stage = Stage::Preparing(background(move || {
                    store
                        .snapshot_required(&cwd)
                        .map(|c| Prepared::Safety(c.tree))
                }));
            } else {
                job.stage = Stage::Act(Action::Clear);
            }
        } else {
            if !supports_file_fork(agent) {
                return Err(t!("agents-chat-rewind-unsupported").to_owned());
            }
            if mode == RewindMode::Conversation {
                job.restore_tree = None;
            }
            if mode == RewindMode::Both && job.restore_tree.is_none() {
                return Err(t!("agents-chat-rewind-no-checkpoint").to_owned());
            }
            let path = view.session_path().ok_or_else(missing)?;
            let offset = row.meta.byte_offset;
            job.stage = Stage::Preparing(background(move || {
                let fork = match agent {
                    ChatAgent::Claude => fork_claude(&path, offset.ok_or("missing offset")?),
                    ChatAgent::Codex => fork_codex(&path, offset.ok_or("missing offset")?),
                    ChatAgent::Pi | ChatAgent::Omp => fork_pi(&path, &point.id),
                    _ => Err("unsupported agent".into()),
                }?;
                Ok(Prepared::Fork(PendingFork {
                    session: fork,
                    launched: false,
                }))
            }));
        }
        Ok(job)
    }

    fn restore(&mut self, app: &App, failure: Option<String>) -> Result<(), String> {
        let store = app
            .agents_hub()
            .borrow()
            .checkpoints()
            .ok_or("checkpoint storage unavailable")?;
        let tree = self.restore_tree.take().ok_or("missing checkpoint")?;
        self.protect_code = false;
        let cwd = self.cwd.clone();
        self.stage = Stage::Restoring(background(move || store.restore(&cwd, &tree)), failure);
        self.next = Instant::now() + TICK;
        Ok(())
    }

    fn advance(&mut self, app: &App, now: Instant) -> Result<(), String> {
        if now >= self.deadline && !matches!(self.stage, Stage::Restoring(..) | Stage::Done) {
            return Err("rewind timed out waiting for the selected session".into());
        }
        match &self.stage {
            Stage::Preparing(rx) => {
                let Some(prepared) = receive(rx)? else {
                    return Ok(());
                };
                let prepared = prepared?;
                if app.chat_process(&self.source) != Some(self.original) {
                    return Err(t!("agents-chat-no-session").to_owned());
                }
                match prepared {
                    Prepared::Safety(tree) => {
                        self.restore_tree = Some(tree);
                        self.stage = Stage::Act(Action::Clear);
                    }
                    Prepared::Fork(fork) => {
                        let hub = app.agents_hub();
                        let hub = hub.borrow();
                        let term = hub
                            .registry()
                            .get(&self.source)
                            .ok_or("terminal disappeared")?;
                        let agent = self.original.agent;
                        let direct = is_direct_agent_terminal(&term.argv, agent);
                        let argv = term.foreground.as_ref().map_or(&term.argv, |f| &f.argv);
                        self.argv = build_resume_argv(agent, argv, &fork.session.resume_arg);
                        self.expected_session.clone_from(&fork.session.session_id);
                        self.fork = Some(fork);
                        self.stage = Stage::Act(if direct { Action::Run } else { Action::Escape });
                    }
                }
            }
            Stage::Act(action) => self.request(app, *action)?,
            Stage::Waiting(..) | Stage::Done => {}
            Stage::Locate => self.locate(app)?,
            Stage::Checking(process, rx) => {
                let Some(matched) = receive(rx)? else {
                    return Ok(());
                };
                if !matched || app.chat_process(&self.destination) != Some(*process) {
                    self.verified = None;
                    self.stage = Stage::Locate;
                } else if self.verified != Some(*process) {
                    // 等待第二次独立定位，过滤刚启动就退出或切换会话的 CLI。
                    self.verified = Some(*process);
                    self.next = now + Duration::from_millis(450);
                    self.stage = Stage::Locate;
                } else if self.restore_tree.is_some() {
                    self.restore(app, None)?;
                } else if self.edit_payload.is_some() {
                    self.request(app, Action::SendEdit)?;
                } else {
                    self.stage = Stage::Done;
                }
            }
            Stage::Restoring(rx, failure) => {
                let Some(result) = receive(rx)? else {
                    return Ok(());
                };
                let result = result.map_err(|err| match failure {
                    Some(reason) => {
                        format!("{reason}. Failed to restore the safety snapshot: {err}")
                    }
                    None => err,
                })?;
                if let Some(reason) = failure {
                    return Err(reason.clone());
                }
                self.files = Some(result.changes.files);
                if self.edit_payload.is_some() {
                    self.stage = Stage::Locate;
                    self.deadline = now + WAIT;
                } else {
                    self.stage = Stage::Done;
                }
            }
        }
        Ok(())
    }

    fn request(&mut self, app: &App, action: Action) -> Result<(), String> {
        let hub = app.agents_hub();
        let terminal = self.destination.clone();
        let keys = |key: &str| RpcRequest::Keys {
            terminal: terminal.clone(),
            keys: vec![key.to_owned()],
        };
        let read = || RpcRequest::Read {
            terminal: terminal.clone(),
            lines: Some(40),
        };
        {
            let hub = hub.borrow();
            let term = hub
                .registry()
                .get(&terminal)
                .ok_or("terminal disappeared")?;
            if !term.live || term.created_ms != self.created_ms {
                return Err("terminal changed".into());
            }
            if matches!(action, Action::WaitShell | Action::Resume) {
                let shell = term.foreground.as_ref().map_or_else(
                    || term.argv.first().map(String::as_str),
                    |f| Some(f.name.as_str()),
                );
                let shell = shell
                    .unwrap_or_default()
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches('-');
                if !matches!(shell, "sh" | "bash" | "zsh" | "fish" | "ksh" | "dash")
                    || app.chat_agent(&terminal).is_some()
                {
                    self.stage = Stage::Act(Action::WaitShell);
                    return Ok(());
                }
                if action == Action::WaitShell {
                    self.stage = Stage::Act(Action::Resume);
                    return Ok(());
                }
            } else if action == Action::InterruptAgain && app.chat_agent(&terminal).is_none() {
                self.stage = Stage::Act(Action::WaitShell);
                return Ok(());
            } else if action != Action::SendEdit
                && (app.chat_process(&terminal) != Some(self.original)
                    || app
                        .agents
                        .chat
                        .views
                        .get(&terminal)
                        .is_none_or(|v| v.session_id.as_ref() != Some(&self.source_session)))
            {
                return Err("agent changed during rewind".into());
            }
            if matches!(
                action,
                Action::Run | Action::Escape | Action::Clear | Action::SendEdit
            ) && matches!(term.state(), State::Working | State::Blocked(_))
            {
                return Err(t!(
                    "agents-chat-rewind-busy-agent",
                    name = self.original.agent.label()
                ));
            }
        }
        let req =
            match action {
                Action::Run => {
                    let size = app.expected_agent_terminal_size();
                    RpcRequest::Run(RunParams {
                        argv: self.argv.clone(),
                        cwd: Some(self.cwd.clone()),
                        on: None,
                        size: Some((size.cols, size.rows)),
                        name: None,
                    })
                }
                Action::Escape => keys("esc"),
                Action::Interrupt | Action::InterruptAgain => keys("ctrl+c"),
                Action::WaitShell => unreachable!(),
                Action::Resume => RpcRequest::Send {
                    terminal,
                    text: shell_join_argv(&self.argv),
                },
                Action::Clear | Action::FinishClear => keys("ctrl+u"),
                Action::Command => RpcRequest::Send {
                    terminal,
                    text: "/rewind".to_owned(),
                },
                Action::ReadList | Action::Verify => read(),
                Action::Up => RpcRequest::Keys {
                    terminal,
                    keys: vec!["up".to_owned(); self.steps],
                },
                Action::Confirm => keys("enter"),
                Action::SendEdit => {
                    let text = self.edit_payload.clone().ok_or("missing edited message")?;
                    if self.verified.is_none()
                        || app.chat_process(&terminal) != self.verified
                        || app.agents.chat.views.get(&self.source).is_none_or(|v| {
                            v.editing_rewind.is_none() || payload(v, &self.cwd) != text
                        })
                    {
                        return Err("draft or session changed during rewind".into());
                    }
                    RpcRequest::Send { terminal, text }
                }
            };
        let id = hub
            .borrow_mut()
            .request(app.link.key, req)
            .ok_or_else(|| t!("agents-chat-disconnected").to_owned())?;
        if matches!(action, Action::Run | Action::Resume)
            && let Some(mut fork) = self.fork.take()
        {
            fork.launched = true;
        }
        if action == Action::Confirm && self.mode == RewindMode::Conversation {
            self.protect_code = true;
        }
        self.stage = Stage::Waiting(id, action);
        Ok(())
    }

    fn ack(&mut self, action: Action, result: &Result<RpcResponse, String>) -> Result<(), String> {
        let response = result.as_ref().map_err(Clone::clone)?;
        let now = Instant::now();
        self.next = now + TICK;
        if action != Action::ReadList {
            self.deadline = now + WAIT;
        }
        self.stage = match (action, response) {
            (Action::Run, RpcResponse::Run(term)) if term.live && term.address != self.source => {
                self.destination.clone_from(&term.address);
                self.created_ms = term.created_ms;
                Stage::Locate
            }
            (Action::ReadList | Action::Verify, RpcResponse::Read(out)) => {
                let highlighted = parse_agy_rewind_highlight(&out.text);
                if action == Action::ReadList {
                    if highlighted.is_none() {
                        self.next = now + Duration::from_millis(250);
                        Stage::Act(Action::ReadList)
                    } else {
                        Stage::Act(Action::Up)
                    }
                } else if highlighted.is_some_and(|h| agy_highlight_matches(&h, &self.text)) {
                    Stage::Act(Action::Confirm)
                } else {
                    return Err("rewind selection does not match the message".into());
                }
            }
            (_, RpcResponse::Ok) => match action {
                Action::Escape => Stage::Act(Action::Interrupt),
                Action::Interrupt => Stage::Act(Action::InterruptAgain),
                Action::InterruptAgain => Stage::Act(Action::WaitShell),
                Action::Resume | Action::FinishClear => Stage::Locate,
                Action::Clear => Stage::Act(Action::Command),
                Action::Command => Stage::Act(Action::ReadList),
                Action::Up => {
                    self.next = now + Duration::from_millis(300);
                    Stage::Act(Action::Verify)
                }
                Action::Confirm => {
                    self.next = now + Duration::from_millis(800);
                    Stage::Act(Action::FinishClear)
                }
                Action::SendEdit => Stage::Done,
                _ => return Err("unexpected rewind acknowledgement".into()),
            },
            _ => return Err("unexpected rewind response".into()),
        };
        Ok(())
    }

    fn locate(&mut self, app: &App) -> Result<(), String> {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let Some(term) = hub.registry().get(&self.destination) else {
            return Ok(());
        };
        if !term.live || term.created_ms != self.created_ms {
            return Err("resumed terminal exited or changed".into());
        }
        let Some(process) = ChatProcess::of(term) else {
            return Ok(());
        };
        if process.agent != self.original.agent || process.pid.is_none() {
            return Ok(());
        }
        let front = Front {
            pid: process.pid,
            cwd: term
                .foreground
                .as_ref()
                .map_or_else(|| term.cwd.clone(), |f| f.cwd.clone()),
            title: term.title.clone(),
        };
        let expected = self.expected_session.clone();
        let remaining = self.remaining_users;
        self.stage = Stage::Checking(
            process,
            background(move || {
                let Some(places) = Places::current() else {
                    return false;
                };
                let Found::Session(session) = places.locate(process.agent, &front) else {
                    return false;
                };
                if session.id != expected {
                    return false;
                }
                let mut transcript = Transcript::new(session);
                if transcript.poll().is_err() {
                    return false;
                }
                // agy 在原会话内截断，单靠 session ID 无法证明 /rewind 已执行。
                process.agent != ChatAgent::Antigravity
                    || transcript
                        .items()
                        .iter()
                        .rev()
                        .take(super::super::MAX_ROWS)
                        .filter(|item| matches!(&***item, ChatItem::User(_)))
                        .count()
                        == remaining
            }),
        );
        Ok(())
    }

    fn commit(self, app: &mut App) {
        let direct = self.source != self.destination;
        if self.mode != RewindMode::Code {
            if let Some(sent) = &self.edit_payload
                && let Some(view) = app.agents.chat.views.get_mut(&self.source)
                && *sent == payload(view, &self.cwd)
            {
                app.cancel_chat_edit(&self.source);
            }
            let view = app
                .agents
                .chat
                .views
                .entry(self.destination.clone())
                .or_default();
            view.source = None;
            view.stick = true;
            if self.edit_payload.is_none() {
                view.field.set_text(&self.text);
                view.field.set_caret(self.text.len(), false);
            }
            view.job = None;
            view.next = None;
            if direct {
                app.open_agent(&self.destination);
                app.set_agent_chat(&self.destination, true);
                if app.chat_process(&self.source) == Some(self.original)
                    && app.chat_process(&self.destination) == self.verified
                    && app
                        .agents
                        .chat
                        .views
                        .get(&self.source)
                        .is_some_and(|v| v.session_id.as_ref() == Some(&self.source_session))
                    && app
                        .agents_hub()
                        .borrow()
                        .registry()
                        .get(&self.source)
                        .is_some_and(|term| {
                            !matches!(term.state(), State::Working | State::Blocked(_))
                        })
                {
                    let id = app.agents_hub().borrow_mut().request(
                        app.link.key,
                        RpcRequest::Kill {
                            terminal: self.source.clone(),
                        },
                    );
                    if let Some(id) = id {
                        app.agents.pending_actions.insert(id, (true, self.source));
                    } else {
                        app.notify(NoticeKind::Warning, t!("agents-chat-disconnected"));
                    }
                }
            }
        }
        app.agents.chat.rewind_dialog = None;
        app.notify_rewind_done(self.mode, self.files);
        app.request_redraw();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::snapshot::agents::{chat_app, mk_term};

    fn fixture(dir: &std::path::Path) -> App {
        let mut app = chat_app(false, dir);
        let mut term = app
            .agents_hub()
            .borrow()
            .registry()
            .get("t66")
            .unwrap()
            .clone();
        term.status.as_mut().unwrap().state = "idle".into();
        app.agents_hub()
            .borrow_mut()
            .replace_for_test(vec![term], 3);
        app.open_chat_rewind("t66", Some(0));
        app
    }

    fn pending(app: &mut App) -> ActiveRewindJob {
        let point = app.agents.chat.rewind_dialog.as_ref().unwrap().points[0].clone();
        let mut job =
            ActiveRewindJob::start(app, "t66".into(), point, RewindMode::Conversation, false)
                .unwrap();
        let Stage::Preparing(rx) = &job.stage else {
            panic!()
        };
        let Prepared::Fork(fork) = rx.recv_timeout(WAIT).unwrap().unwrap() else {
            panic!()
        };
        job.expected_session.clone_from(&fork.session.session_id);
        job.fork = Some(fork);
        job.stage = Stage::Waiting(77, Action::Run);
        job
    }

    #[test]
    fn disconnect_cleans_unlaunched_fork_and_stops_resend_during_restore() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        let mut job = pending(&mut app);
        let file = job.fork.as_ref().unwrap().session.file.clone();
        assert!(file.exists());
        job.stage = Stage::Act(Action::Run);
        app.agents.chat.active_job = Some(job);
        app.disconnect_chat();
        assert!(!file.exists());
        assert!(app.agents.chat.active_job.is_none());

        let mut app = fixture(dir.path());
        let mut job = pending(&mut app);
        job.edit_payload = Some("do not resend".into());
        let (tx, rx) = mpsc::channel();
        job.stage = Stage::Restoring(rx, None);
        app.agents.chat.active_job = Some(job);
        app.disconnect_chat();
        let job = app.agents.chat.active_job.as_ref().unwrap();
        assert!(matches!(job.stage, Stage::Restoring(_, Some(_))));
        tx.send(Err("git failed".into())).unwrap();
        assert!(app.drive_active_rewind(job.next).is_none());
        assert!(app.agents.chat.active_job.is_none());
    }

    #[test]
    fn run_ack_does_not_kill_source_until_verified() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        let hub = app.agents_hub();
        let old = hub.borrow().registry().get("t66").unwrap().clone();
        let mut new = mk_term("t99", None, "/repo", "idle", 500, true);
        new.foreground = old.foreground.clone();
        new.foreground.as_mut().unwrap().pid = Some(5555);
        hub.borrow_mut().replace_for_test(vec![old, new.clone()], 4);
        app.agents.chat.active_job = Some(pending(&mut app));
        let response = Ok(RpcResponse::Run(Box::new(new)));
        assert!(!app.receive_rewind_action_response(88, &response));
        assert!(app.receive_rewind_action_response(77, &response));
        let killed = || {
            hub.borrow()
                .sent_requests_for_test()
                .iter()
                .any(|r| matches!(r,RpcRequest::Kill{terminal} if terminal=="t66"))
        };
        assert!(!killed());
        let process = app.chat_process("t99").unwrap();
        for matched in [false, true, true] {
            let (tx, rx) = mpsc::channel();
            tx.send(matched).unwrap();
            let job = app.agents.chat.active_job.as_mut().unwrap();
            job.stage = Stage::Checking(process, rx);
            let now = job.next;
            if app.drive_active_rewind(now).is_some() {
                assert!(!killed());
            }
        }
        assert!(killed());
        assert_eq!(
            app.agents.chat.views["t99"].field.text(),
            app.agents.chat.views["t66"]
                .rows
                .first()
                .and_then(|r| match &*r.item {
                    ChatItem::User(s) => Some(s.as_str()),
                    _ => None,
                })
                .unwrap()
        );
    }

    #[test]
    fn edit_keeps_complete_draft_during_poll_and_failed_resume() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        app.close_rewind_dialog();
        app.start_chat_edit("t66", 0);
        let view = app.agents.chat.views.get_mut("t66").unwrap();
        let _in_flight = view.source.take();
        view.field.set_text("edited");
        view.attachments.push(ChatAttachment {
            path: "/repo/image.png".into(),
            name: "image.png".into(),
            is_image: true,
            thumb: None,
        });
        view.cites
            .push(super::super::super::cite::make_cite_from_range(1, "selected", 0..8).unwrap());
        app.submit_chat_edit("t66");
        let job = app.agents.chat.active_job.as_mut().unwrap();
        let text = job.edit_payload.as_ref().unwrap();
        assert!(
            text.contains("edited") && text.contains("> selected") && text.contains("image.png")
        );
        let Stage::Preparing(rx) = &job.stage else {
            panic!()
        };
        assert!(rx.recv_timeout(WAIT).unwrap().is_ok());
        job.stage = Stage::Waiting(42, Action::Resume);
        assert!(app.receive_rewind_action_response(42, &Err("resume rejected".into())));
        assert!(app.agents.chat.active_job.is_none());
        let view = &app.agents.chat.views["t66"];
        assert_eq!(view.field.text(), "edited");
        assert_eq!(view.attachments.len(), 1);
        assert_eq!(view.cites.len(), 1);
        assert!(view.editing_rewind.is_some());
    }
}
