//! 本机聊天的显式队列。仅当前台会话重新定位成功，才把一条消息交给普通发送泵。
//! 磁盘记录仅恢复为待确认项，不能靠写入本地文件触发终端输入。
use super::*;
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use winc_config::Json;

const MAX_ITEMS: usize = 20;
const MAX_BYTES: usize = 64 * 1024;
const DELAYS: &[u64] = &[5, 15, 30, 60, 120, 180, 300, 480, 1440, 1];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum Action {
    Toggle,
    Delay,
    Queue,
    Later,
    Resume,
    Next,
    Now(u64),
    Cancel(u64),
}

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn fingerprint(fields: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for field in fields {
        hash.update((field.len() as u64).to_le_bytes());
        hash.update(field);
    }
    format!("{:x}", hash.finalize())
}

fn scope(address: &str, view: &ChatView, term: &Terminal) -> Option<String> {
    let process = view.target?;
    let pid = process.pid.filter(|pid| *pid != 0)?;
    let session = view
        .session_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())?;
    let path = view.session_path.as_ref()?;
    let cwd = &term.foreground.as_ref()?.cwd;
    if !winc_agent::tree::is_local(address)
        || address != term.address
        || !term.live
        || view.phase != Phase::Ready
        || ChatProcess::of(term) != Some(process)
        || path.as_os_str().is_empty()
        || cwd.as_os_str().is_empty()
        || winc_backend::is_remote(cwd)
        || winc_backend::is_remote(path)
    {
        return None;
    }
    Some(fingerprint(&[
        address.as_bytes(),
        process.agent.label().as_bytes(),
        &pid.to_le_bytes(),
        &term.created_ms.to_le_bytes(),
        cwd.as_os_str().as_encoded_bytes(),
        session.as_bytes(),
        path.as_os_str().as_encoded_bytes(),
    ]))
}

fn is_limit(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "usage limit",
        "usage_limit",
        "rate limit",
        "rate_limit",
        "hit your limit",
        "hit the limit",
        "quota exceeded",
        "out of extra usage",
        "使用限额",
        "用量上限",
        "达到限额",
        "额度已用完",
    ]
    .iter()
    .any(|s| text.contains(s))
}

// 不从普通对话文本、历史错误或用户输入推断授权。新一轮即使报同样的错也需重新选择。
fn limit_marker(view: &ChatView, term: &Terminal) -> Option<String> {
    let row = view.rows.last()?;
    let msg = match row.item.as_ref() {
        ChatItem::Error(text) if is_limit(text) => text.as_str(),
        _ if term.state() == State::Error => term
            .status
            .as_ref()?
            .msg
            .as_deref()
            .filter(|s| is_limit(s))?,
        _ => return None,
    };
    let meta = &row.meta;
    let key = format!(
        "{:?}/{:?}/{:?}/{:?}/{}",
        meta.id, meta.timestamp_ms, meta.byte_offset, term.status_ms, term.turn
    );
    Some(fingerprint(&[key.as_bytes(), msg.as_bytes()]))
}

#[derive(Debug)]
struct Item {
    id: u64,
    due: u64, // 0 表示下次空闲
    text: String,
    resume: Option<String>,
    paused: bool,
}

impl Item {
    fn encode(&self) -> String {
        Json::object([
            ("due", Json::String(self.due.to_string())),
            ("text", Json::String(self.text.clone())),
            (
                "resume",
                self.resume.clone().map_or(Json::Null, Json::String),
            ),
        ])
        .compact()
    }

    fn decode(id: u64, raw: &str) -> Option<Self> {
        let data = Json::parse(raw)?;
        let text = data.get("text")?.as_str()?.trim();
        if !valid_text(text) {
            return None;
        }
        let resume = match data.get("resume")? {
            Json::Null => None,
            Json::String(key) if key.len() == 64 => Some(key.clone()),
            _ => return None,
        };
        Some(Self {
            id,
            text: text.to_owned(),
            due: data.get("due")?.as_str()?.parse().ok()?,
            resume,
            paused: true,
        })
    }
}

fn valid_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_BYTES
        && !text.starts_with('/')
        && !text
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
}

#[derive(Default)]
pub(crate) struct Scheduler {
    queues: HashMap<String, Queue>,
    checking: Option<Check>,
    #[cfg(test)]
    root: Option<PathBuf>,
}

struct Check {
    key: String,
    id: u64,
    manual: bool,
    started: Instant,
}

#[derive(Default)]
struct Queue {
    items: Vec<Item>,
    index: usize,
    delay: usize,
    open: bool,
    // 在 hc 报告新一轮前不连续投递多条消息。
    sent_turn: Option<u64>,
    last_minute: Option<u64>,
}

impl Scheduler {
    fn directory(&self, key: &str) -> io::Result<PathBuf> {
        #[cfg(test)]
        let root = self.root.clone();
        #[cfg(not(test))]
        let root = winc_config::state_path().map(|p| p.with_file_name("chat-schedule-v1"));
        Ok(root.ok_or(io::ErrorKind::NotFound)?.join(key))
    }

    fn queue(&mut self, key: &str) -> io::Result<&mut Queue> {
        let dir = self.directory(key)?;
        match self.queues.entry(key.to_owned()) {
            std::collections::hash_map::Entry::Occupied(entry) => Ok(entry.into_mut()),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let mut queue = Queue::default();
                if dir.try_exists()? {
                    for file in std::fs::read_dir(dir)? {
                        let file = file?;
                        let path = file.path();
                        if path.extension().is_none_or(|s| s != "json")
                            || !file.file_type()?.is_file()
                        {
                            continue;
                        }
                        let Some(id) = path.file_stem().and_then(|s| s.to_str()?.parse().ok())
                        else {
                            continue;
                        };
                        if file.metadata()?.len() > (MAX_BYTES * 6 + 256) as u64 {
                            continue;
                        }
                        if let Some(item) = Item::decode(id, &std::fs::read_to_string(path)?) {
                            queue.items.push(item);
                        }
                        if queue.items.len() >= MAX_ITEMS {
                            break;
                        }
                    }
                    queue.items.sort_by_key(|item| item.id);
                }
                Ok(entry.insert(queue))
            }
        }
    }

    // 每条消息独占一个文件。写入成功才清空草稿，取消和发送都必须先独占地移除同一个文件。
    fn save(&mut self, key: &str, item: Item) -> io::Result<()> {
        let dir = self.directory(key)?;
        std::fs::create_dir_all(&dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
        temp.write_all(item.encode().as_bytes())?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(file_path(&dir, item.id))?;
        let queue = self.queues.get_mut(key).unwrap();
        queue.index = queue.items.len();
        queue.items.push(item);
        queue.open = false;
        Ok(())
    }

    fn take(&mut self, key: &str, id: u64) -> io::Result<Item> {
        let path = file_path(&self.directory(key)?, id);
        let queue = self.queues.get_mut(key).ok_or(io::ErrorKind::NotFound)?;
        let at = queue
            .items
            .iter()
            .position(|i| i.id == id)
            .ok_or(io::ErrorKind::NotFound)?;
        let result = std::fs::remove_file(path);
        if let Err(e) = result {
            if e.kind() != io::ErrorKind::NotFound {
                queue.items[at].paused = true;
                return Err(e);
            }
            queue.items.remove(at);
            queue.index = 0;
            return Err(e);
        }
        let item = queue.items.remove(at);
        queue.index = queue.index.min(queue.items.len().saturating_sub(1));
        if self
            .checking
            .as_ref()
            .is_some_and(|c| c.key == key && c.id == id)
        {
            self.checking = None;
        }
        Ok(item)
    }

    fn pause_check(&mut self) {
        if let Some(check) = self.checking.take()
            && let Some(item) = self
                .queues
                .get_mut(&check.key)
                .and_then(|q| q.items.iter_mut().find(|i| i.id == check.id))
        {
            item.paused = true;
        }
    }
}

fn file_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.json"))
}

pub(crate) struct Panel {
    pub(crate) open: bool,
    pub(crate) minutes: u64,
    pub(crate) can_resume: bool,
    pub(crate) current: Option<(u64, String)>,
    pub(crate) multiple: bool,
}

impl App {
    fn schedule_context(
        &self,
        address: &str,
        view: &ChatView,
    ) -> Option<(String, State, u64, Option<String>)> {
        if self.is_remote_window() {
            return None;
        }
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let term = hub.registry().get(address)?;
        Some((
            scope(address, view, term)?,
            term.state(),
            term.turn,
            limit_marker(view, term),
        ))
    }

    pub(crate) fn schedule_panel(&self, address: &str, view: &ChatView) -> Option<Panel> {
        let (key, _, _, marker) = self.schedule_context(address, view)?;
        let scheduler = &self.agents.chat.schedule;
        let queue = scheduler.queues.get(&key);
        let current = queue.and_then(|q| {
            let item = q.items.get(q.index)?;
            let state = if scheduler
                .checking
                .as_ref()
                .is_some_and(|c| c.key == key && c.id == item.id)
            {
                t!("agents-schedule-checking").to_owned()
            } else if item.paused {
                t!("agents-schedule-paused").to_owned()
            } else if item.due == 0 {
                t!("agents-schedule-queue").to_owned()
            } else {
                t!(
                    "agents-schedule-after",
                    minutes = item.due.saturating_sub(millis()).div_ceil(60_000)
                )
            };
            let label = format!(
                "{}/{} · {} · {}",
                q.index + 1,
                q.items.len(),
                state,
                composer::one_line_preview(&item.text)
            );
            Some((item.id, label))
        });
        Some(Panel {
            open: queue.is_some_and(|q| q.open),
            minutes: DELAYS[queue.map_or(0, |q| q.delay)],
            can_resume: marker.is_some()
                && !queue.is_some_and(|q| q.items.iter().any(|item| item.resume == marker)),
            multiple: queue.is_some_and(|q| q.items.len() > 1),
            current,
        })
    }

    fn schedule_foreground(&self, address: &str) -> bool {
        self.window.focused
            && !self.unseen()
            && !self.presence().is_parked()
            && self.focus == Focus::AgentChat
            && !self.modal_open()
            && !self.settings.open
            && !self.overlays.has_dialog()
            && !self.overlays.picker.open
            && self
                .editor
                .active()
                .and_then(|d| self.chat_address(d.id))
                .as_deref()
                == Some(address)
            && self.agents.chat.active_job.is_none()
            && self.agents.chat.rewind_dialog.is_none()
    }

    fn schedule_warning(&mut self, message: &str) {
        self.notify(crate::app::NoticeKind::Warning, message.to_owned());
    }

    pub(super) fn press_chat_schedule(&mut self, address: &str, action: Action) {
        self.request_redraw();
        let Some(view) = self.agents.chat.views.get(address) else {
            return;
        };
        if view.media.annotating() && !matches!(action, Action::Cancel(_) | Action::Next) {
            self.schedule_warning(t!("agents-schedule-hold"));
            return;
        }
        let Some((key, _, _, marker)) = self.schedule_context(address, view) else {
            self.schedule_warning(t!("agents-schedule-identity"));
            return;
        };
        let Ok(queue) = self.agents.chat.schedule.queue(&key) else {
            self.schedule_warning(t!("agents-schedule-storage"));
            return;
        };
        match action {
            Action::Toggle => queue.open = !queue.open,
            Action::Delay => queue.delay = (queue.delay + 1) % DELAYS.len(),
            Action::Next => queue.index = (queue.index + 1) % queue.items.len().max(1),
            Action::Cancel(id) => {
                if self.agents.chat.schedule.take(&key, id).is_err() {
                    self.schedule_warning(t!("agents-schedule-storage"));
                }
            }
            Action::Now(id) => {
                if queue.items.iter().any(|i| i.id == id) {
                    self.begin_check(address, key, id, true);
                }
            }
            Action::Queue | Action::Later | Action::Resume => {
                let view = &self.agents.chat.views[address];
                let resume = action == Action::Resume;
                let text = if resume {
                    if marker.is_none() || queue.items.iter().any(|i| i.resume == marker) {
                        self.schedule_warning(t!("agents-schedule-invalid"));
                        return;
                    }
                    t!("agents-schedule-continue")
                } else {
                    view.field.text().trim()
                };
                if queue.items.len() >= MAX_ITEMS || text.len() > MAX_BYTES {
                    self.schedule_warning(t!("agents-schedule-full"));
                    return;
                }
                if !valid_text(text)
                    || view.editing_rewind.is_some()
                    || (!resume
                        && (!view.attachments.is_empty()
                            || !view.cites.is_empty()
                            || view.saving_images != 0))
                {
                    self.schedule_warning(t!("agents-schedule-text"));
                    return;
                }
                let due = if action == Action::Queue {
                    0
                } else {
                    millis() + DELAYS[queue.delay] * 60_000
                };
                let item = Item {
                    id: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_nanos() as u64,
                    due,
                    text: text.to_owned(),
                    resume: if resume { marker } else { None },
                    paused: false,
                };
                if self.agents.chat.schedule.save(&key, item).is_err() {
                    self.schedule_warning(t!("agents-schedule-storage"));
                    return;
                }
                if !resume && let Some(view) = self.agents.chat.views.get_mut(address) {
                    view.field.remember();
                    view.field.set_text("");
                    view.popup.close();
                }
            }
        }
    }

    // 强制下轮读取绕开 LOCATE 缓存；等待 apply_chat 接受本轮或更晚的结果。
    fn begin_check(&mut self, address: &str, key: String, id: u64, manual: bool) {
        if self.agents.chat.schedule.checking.is_some() {
            return;
        }
        if !self.schedule_foreground(address) {
            self.schedule_warning(t!("agents-schedule-identity"));
            return;
        }
        self.agents.chat.schedule.checking = Some(Check {
            key,
            id,
            manual,
            started: Instant::now(),
        });
        let view = self.agents.chat.views.get_mut(address).unwrap();
        if let Some(source) = &mut view.source {
            source.located -= LOCATE;
        }
        view.next = None;
        self.request_redraw();
    }

    pub(super) fn chat_schedule_tick(&mut self, now: Instant) -> Option<Instant> {
        let address = self.editor.active().and_then(|d| self.chat_address(d.id));
        let context = address
            .as_deref()
            .and_then(|a| self.schedule_context(a, self.agents.chat.views.get(a)?));
        let foreground = address
            .as_deref()
            .is_some_and(|a| self.schedule_foreground(a));
        let active = context.as_ref().filter(|_| foreground).map(|c| &c.0);
        let wall = millis();
        let scheduler = &mut self.agents.chat.schedule;
        // 到期时不在前台，或睡眠后错过发送时间，均改成明确的手动确认。
        let mut redraw = false;
        for (key, queue) in &mut scheduler.queues {
            for item in &mut queue.items {
                if !item.paused
                    && item.due <= wall
                    && (Some(key) != active || (item.due != 0 && wall - item.due > 60_000))
                {
                    item.paused = true;
                    redraw = true;
                }
            }
        }
        if let Some(check) = &scheduler.checking
            && (Some(&check.key) != active
                || now.saturating_duration_since(check.started) > Duration::from_secs(10))
        {
            scheduler.pause_check();
            redraw = true;
        }
        if redraw {
            self.request_redraw();
        }
        let (key, state, turn, marker) = context?;
        let address = address?;
        let scheduler = &mut self.agents.chat.schedule;
        let is_new = !scheduler.queues.contains_key(&key);
        let queue = scheduler.queue(&key).ok()?;
        if queue.items.is_empty() || !foreground {
            return None;
        }
        if is_new {
            self.request_redraw();
            return None;
        }
        let view = &self.agents.chat.views[&address];
        let blocked = view.media.annotating()
            || view.permissions.dialog.is_some()
            || view.permissions.pending
            || view.editing_rewind.is_some()
            || view.picker.is_some()
            || view.popup.is_open()
            || view.saving_images != 0
            || view
                .outgoing
                .iter()
                .any(|o| !matches!(o.stage, Stage::Sent(_)));
        if scheduler.checking.is_none() {
            let queue = scheduler.queues.get_mut(&key)?;
            let item = queue
                .items
                .iter_mut()
                .filter(|i| !i.paused)
                .min_by_key(|i| (i.due, i.id))?;
            if item.due > wall {
                // 普通轮询已经会唤醒窗口；只需要在分钟值改变时刷新倒计时。
                let remaining = item.due - wall;
                let minute = remaining.div_ceil(60_000);
                if queue.last_minute != Some(minute) {
                    queue.last_minute = Some(minute);
                    self.request_redraw();
                }
                return Some(now + Duration::from_millis(remaining.min(60_000)));
            }
            if view.media.annotating() {
                item.paused = true;
                self.request_redraw();
                return None;
            }
            if state == State::Working || !view.outgoing.is_empty() || queue.sent_turn == Some(turn)
            {
                return None;
            }
            if blocked || !eligible(item, state, marker.as_deref(), false) {
                item.paused = true;
                self.request_redraw();
                return None;
            }
            let id = item.id;
            self.begin_check(&address, key, id, false);
            return Some(now + Duration::from_millis(10));
        }
        let check = scheduler.checking.as_ref()?;
        let id = check.id;
        let manual = check.manual;
        if view
            .source
            .as_ref()
            .is_none_or(|s| s.located < check.started)
        {
            if let Some(v) = self.agents.chat.views.get_mut(&address)
                && v.job.is_none()
            {
                if let Some(s) = &mut v.source {
                    s.located = check.started - LOCATE;
                }
                v.next = None;
            }
            return Some(now + Duration::from_millis(100));
        }
        let queue = scheduler.queues.get(&key)?;
        let item = queue.items.iter().find(|i| i.id == id)?;
        if blocked
            || (!manual && (!view.outgoing.is_empty() || item.paused || wall < item.due))
            || !eligible(item, state, marker.as_deref(), manual)
            || !self.chat_can_send(&address)
        {
            self.agents.chat.schedule.pause_check();
            self.schedule_warning(t!("agents-schedule-hold"));
            self.request_redraw();
            return None;
        }
        let scheduler = &mut self.agents.chat.schedule;
        let Ok(item) = scheduler.take(&key, id) else {
            scheduler.pause_check();
            self.schedule_warning(t!("agents-schedule-storage"));
            return None;
        };
        scheduler.queues.get_mut(&key)?.sent_turn = Some(turn);
        let view = self.agents.chat.views.get_mut(&address)?;
        // 同一个 UI 事件内立即进入 pump_chat，不等快照、不发送 Esc、不动正在编辑的草稿。
        view.outgoing.push(Outgoing {
            seen: view.count(&item.text)
                + view.outgoing.iter().filter(|o| o.text == item.text).count(),
            seen_users: view.user_count() + view.outgoing.len(),
            payload: item.text.clone(),
            text: item.text,
            attachment_names: Vec::new(),
            attachments: Vec::new(),
            cites: Vec::new(),
            stage: Stage::SnapshotReady,
        });
        view.stick = true;
        view.note = None;
        self.pump_chat(&address);
        self.request_redraw();
        None
    }
}

fn eligible(item: &Item, state: State, marker: Option<&str>, manual: bool) -> bool {
    if item.resume.is_some() && item.resume.as_deref() != marker {
        return false;
    }
    if manual {
        return !matches!(state, State::Blocked(_) | State::Exited | State::Unknown);
    }
    if item.resume.is_some() {
        return matches!(state, State::Idle | State::Done | State::Error);
    }
    marker.is_none() && matches!(state, State::Idle | State::Done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(dir: &Path) -> App {
        let mut app = crate::app::snapshot::agents::chat_app(false, dir);
        app.window.focused = true;
        app.agents.chat.schedule.root = Some(dir.join("queue"));
        let hub = app.agents_hub();
        hub.borrow_mut().simulate_replies = true;
        hub.borrow_mut()
            .set_state_for_test(winc_agent::ConnectionState::Ready);
        app
    }

    fn update(app: &App, change: impl FnOnce(&mut Terminal)) {
        let hub = app.agents_hub();
        let mut term = hub.borrow().registry().get("t66").unwrap().clone();
        change(&mut term);
        hub.borrow_mut().replace_for_test(vec![term], 9);
    }

    fn sends(app: &App) -> Vec<String> {
        app.agents_hub()
            .borrow()
            .sent_requests_for_test()
            .iter()
            .filter_map(|request| match request {
                RpcRequest::Send { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn queue(app: &mut App, action: Action) -> (String, u64) {
        app.edit_field(|f| f.insert("排队\n第二行"));
        app.press_chat_schedule("t66", action);
        let (key, q) = app.agents.chat.schedule.queues.iter().next().unwrap();
        assert!(app.shown_chat_view().unwrap().field.text().is_empty());
        (key.clone(), q.items[0].id)
    }

    #[test]
    fn immediate_send_while_working_rechecks_session_and_preserves_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        let (_, id) = queue(&mut app, Action::Queue);
        app.chat_schedule_tick(Instant::now());
        assert!(sends(&app).is_empty());
        app.edit_field(|f| f.insert("新草稿"));
        app.press_chat_schedule("t66", Action::Now(id));
        app.chat_schedule_tick(Instant::now());
        assert!(sends(&app).is_empty());
        app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
        app.chat_schedule_tick(Instant::now());
        assert_eq!(sends(&app), ["排队\n第二行"]);
        assert_eq!(app.shown_chat_view().unwrap().field.text(), "新草稿");
    }

    #[test]
    fn scheduled_due_only_once_and_cancel_wins_during_verification() {
        for cancel in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let mut app = fixture(dir.path());
            update(&app, |t| t.status.as_mut().unwrap().state = "idle".into());
            let (key, id) = queue(&mut app, Action::Later);
            app.chat_schedule_tick(Instant::now());
            assert!(app.agents.chat.schedule.checking.is_none());
            app.agents.chat.schedule.queues.get_mut(&key).unwrap().items[0].due = millis();
            app.chat_schedule_tick(Instant::now());
            assert!(app.agents.chat.schedule.checking.is_some());
            if cancel {
                app.press_chat_schedule("t66", Action::Cancel(id));
            }
            app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
            app.chat_schedule_tick(Instant::now());
            app.chat_schedule_tick(Instant::now());
            assert_eq!(sends(&app).len(), usize::from(!cancel));
            assert!(app.agents.chat.schedule.queues[&key].items.is_empty());
        }
    }

    #[test]
    fn session_process_remote_and_background_never_receive_stale_text() {
        for case in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let mut app = fixture(dir.path());
            let (key, id) = queue(&mut app, Action::Later);
            app.press_chat_schedule("t66", Action::Now(id));
            app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
            match case {
                0 => app.window.focused = false,
                1 => update(&app, |t| t.foreground.as_mut().unwrap().pid = Some(777)),
                2 => app.shown_chat_view_mut().unwrap().session_id = Some("other".into()),
                3 => update(&app, |t| {
                    t.status.as_mut().unwrap().state = "blocked".into()
                }),
                _ => {
                    let mut term = app
                        .agents_hub()
                        .borrow()
                        .registry()
                        .get("t66")
                        .unwrap()
                        .clone();
                    term.address = "server/t66".into();
                    assert!(scope(&term.address, app.shown_chat_view().unwrap(), &term).is_none());
                    update(&app, |t| t.created_ms += 1);
                }
            }
            app.chat_schedule_tick(Instant::now());
            assert!(sends(&app).is_empty());
            assert!(app.agents.chat.schedule.queues[&key].items[0].paused);
        }
    }

    #[test]
    fn restore_is_manual_and_file_can_only_be_claimed_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        let (key, id) = queue(&mut app, Action::Later);
        let mut other = Scheduler {
            root: app.agents.chat.schedule.root.clone(),
            ..Scheduler::default()
        };
        let restored = &other.queue(&key).unwrap().items[0];
        assert!(restored.paused);
        assert_eq!(restored.text, "排队\n第二行");
        assert!(other.queue("unrelated").unwrap().items.is_empty());
        app.press_chat_schedule("t66", Action::Cancel(id));
        assert!(other.take(&key, id).is_err());
        assert!(other.queue(&key).unwrap().items.is_empty());
        assert!(!valid_text("/rewind"));
        assert!(!valid_text("a\u{1b}b"));
    }

    #[test]
    fn annotation_blocks_queue_and_inflight_verification() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        let (key, id) = queue(&mut app, Action::Later);
        app.press_chat_schedule("t66", Action::Now(id));
        app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
        app.shown_chat_view_mut()
            .unwrap()
            .attachments
            .push(ChatAttachment {
                path: dir.path().join("annotate.png"),
                name: "annotate.png".into(),
                is_image: true,
                thumb: None,
            });
        app.press_chat_media("t66", media::MediaPart::MarkAttachment(0));
        assert!(app.shown_chat_view().unwrap().media.annotating());
        app.shown_chat_view_mut()
            .unwrap()
            .field
            .set_text("保留文字");
        app.press_chat_schedule("t66", Action::Queue);
        app.chat_schedule_tick(Instant::now());
        assert!(sends(&app).is_empty());
        assert!(app.agents.chat.schedule.queues[&key].items[0].paused);
        assert_eq!(app.shown_chat_view().unwrap().attachments.len(), 1);
        assert_eq!(app.shown_chat_view().unwrap().field.text(), "保留文字");
    }

    #[test]
    fn visible_toolbar_opens_queue_and_cancel_actions() {
        use crate::app::agents::AgentTarget;
        use crate::app::snapshot::{click, paint};
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        let press = |app: &mut App, action| {
            paint(app);
            let rect = app
                .hits
                .agents
                .iter()
                .find_map(|(rect, target)| match target {
                    AgentTarget::Chat {
                        part: ChatPart::Schedule(a),
                        ..
                    } if *a == action => Some(*rect),
                    _ => None,
                })
                .expect("schedule action missing");
            click(app, (rect.x + rect.w / 2., rect.y + rect.h / 2.));
        };
        app.edit_field(|f| f.insert("test"));
        press(&mut app, Action::Toggle);
        press(&mut app, Action::Delay);
        press(&mut app, Action::Later);
        let id = app
            .agents
            .chat
            .schedule
            .queues
            .values()
            .next()
            .unwrap()
            .items[0]
            .id;
        press(&mut app, Action::Cancel(id));
        assert!(
            app.agents
                .chat
                .schedule
                .queues
                .values()
                .all(|q| q.items.is_empty())
        );
    }

    #[test]
    fn resume_requires_opt_in_and_same_limit_event() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture(dir.path());
        update(&app, |t| {
            let status = t.status.as_mut().unwrap();
            status.state = "error".into();
            status.msg = Some("You've hit your usage limit.".into());
        });
        app.edit_field(|f| f.insert("保留"));
        app.chat_schedule_tick(Instant::now());
        assert!(
            app.agents
                .chat
                .schedule
                .queues
                .values()
                .all(|q| q.items.is_empty())
        );
        app.press_chat_schedule("t66", Action::Resume);
        app.press_chat_schedule("t66", Action::Resume);
        let q = app.agents.chat.schedule.queues.values_mut().next().unwrap();
        assert_eq!(q.items.len(), 1);
        let item = &q.items[0];
        assert!(eligible(item, State::Error, item.resume.as_deref(), false));
        assert!(!eligible(item, State::Error, Some("different"), true));
        assert!(!eligible(
            item,
            State::Blocked(None),
            item.resume.as_deref(),
            false
        ));
        assert_eq!(app.shown_chat_view().unwrap().field.text(), "保留");
        assert!(sends(&app).is_empty());
        app.agents
            .chat
            .schedule
            .queues
            .values_mut()
            .next()
            .unwrap()
            .items[0]
            .due = millis();
        app.chat_schedule_tick(Instant::now());
        app.load_chat_for_test("t66", 4242, &[dir.path().to_owned()]);
        app.chat_schedule_tick(Instant::now());
        assert_eq!(sends(&app), [t!("agents-schedule-continue")]);
        assert_eq!(app.shown_chat_view().unwrap().field.text(), "保留");
    }
}
