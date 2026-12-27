//! 权限弹窗只操作当前前台。按键前重读问题，移动后再次验证光标，绝不重试提交。
mod screen;
pub(crate) use screen::{Screen, mode};

use super::{
    App, ChatAgent, ChatPart, ChatProcess, Focus, Key, NamedKey, Rect, RequestId, RpcRequest, State,
};
use std::time::{Duration, Instant};
use winc_agent::{Kind, RpcResponse};
use winc_i18n::t;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    process: ChatProcess,
    session: Option<String>,
    turn: u64,
    blocked: Option<(Option<u64>, Option<String>)>,
}

#[derive(Default)]
pub(crate) struct Permissions {
    pub(crate) dialog: Option<Dialog>,
    seen: Option<Identity>,
    pub(crate) current: Option<&'static str>,
    pub(crate) pending: bool,
}

impl Permissions {
    pub(super) fn context_changed(&mut self) {
        self.current = None;
        self.pending = false;
    }
    pub(super) fn leave(&mut self) {
        self.dialog = None;
        self.seen = None;
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Open,
    Read,
    Verify(Option<usize>),
    Move(usize),
    CheckCursor(usize),
    VerifyMulti,
    MoveMulti(usize),
    CheckMoveMulti(usize),
    Toggle(usize),
    CheckToggle(usize, bool),
    Submit(usize),
    Escape,
    After(usize),
}

pub(crate) struct Dialog {
    identity: Identity,
    next: Option<(Instant, Step)>,
    inflight: Option<(RequestId, Step)>,
    attempts: u8,
    close_on_load: bool,
    pub(crate) screen: Option<Screen>,
    pub(crate) selected: Option<usize>,
    /// 多选提示中每一项的目标勾选状态（与 `screen.options` 等长）。
    pub(crate) checked: Vec<bool>,
    /// 多选提示中键盘导航的当前焦点项下标。
    pub(crate) focus: Option<usize>,
    pub(crate) error: Option<&'static str>,
    pub(crate) expanded: bool,
    pub(crate) bounds: Rect,
    pub(crate) scroll: f32,
    pub(crate) max_scroll: f32,
    pub(crate) reveal: bool,
}

impl Dialog {
    fn new(identity: Identity) -> Self {
        Self {
            identity,
            next: None,
            inflight: None,
            attempts: 0,
            close_on_load: false,
            screen: None,
            selected: None,
            checked: Vec::new(),
            focus: None,
            error: None,
            expanded: false,
            bounds: Rect::default(),
            scroll: 0.,
            max_scroll: 0.,
            reveal: false,
        }
    }
    pub(crate) fn is_multi(&self) -> bool {
        self.screen.as_ref().is_some_and(|s| s.multi)
    }
    pub(crate) fn can_submit(&self) -> bool {
        match &self.screen {
            Some(s) if s.multi => s
                .checked
                .iter()
                .zip(self.checked.iter())
                .any(|(slot, &on)| slot.is_some() && on),
            _ => self.selected.is_some(),
        }
    }
    fn sync_screen_state(&mut self, screen: &Screen) {
        self.checked = screen.checked.iter().map(|c| c.unwrap_or(false)).collect();
        self.focus = None;
    }
    pub(crate) fn prompt(&self) -> bool {
        self.identity.blocked.is_some()
    }
    pub(crate) fn busy(&self) -> bool {
        self.inflight.is_some() || self.next.is_some()
    }
    fn fail(&mut self, err: &'static str) {
        self.next = None;
        self.inflight = None;
        self.close_on_load = false;
        self.error = Some(err);
        self.selected = None;
        self.checked.clear();
        self.focus = None;
        self.screen = None;
    }
    fn schedule(&mut self, step: Step, ms: u64) {
        self.next = Some((Instant::now() + Duration::from_millis(ms), step));
    }

    fn request(&mut self, app: &App, address: &str, step: Step) -> bool {
        let terminal = address.to_owned();
        let keys = |keys| RpcRequest::Keys {
            terminal: address.to_owned(),
            keys,
        };
        let req = match step {
            Step::Open => RpcRequest::Send {
                terminal,
                text: "/permissions".into(),
            },
            Step::Read
            | Step::After(_)
            | Step::Verify(_)
            | Step::CheckCursor(_)
            | Step::VerifyMulti
            | Step::CheckMoveMulti(_)
            | Step::CheckToggle(..) => RpcRequest::Read {
                terminal,
                lines: Some(0),
            },
            Step::Move(i) | Step::MoveMulti(i) => {
                let Some(s) = &self.screen else { return false };
                let key = if i > s.cursor { "down" } else { "up" };
                keys(vec![key.into(); i.abs_diff(s.cursor)])
            }
            Step::Toggle(_) => keys(vec!["space".into()]),
            Step::Submit(_) => keys(vec!["enter".into()]),
            Step::Escape => keys(vec!["esc".into()]),
        };
        let id = app.agents_hub().borrow_mut().request(app.link.key, req);
        self.inflight = id.map(|id| (id, step));
        if id.is_none() {
            self.fail(t!("agents-chat-disconnected"));
        }
        id.is_some()
    }

    /// 只有验证了原始问题与全部选项，才构造下一次按键。
    fn verify(&self, screen: Option<&Screen>, choice: Option<usize>, moved: bool) -> Option<Step> {
        let old = self.screen.as_ref()?;
        let now = screen?;
        if !old.same_question(now) {
            return None;
        }
        if moved {
            return choice.filter(|&i| i == now.cursor).map(Step::Submit);
        }
        if old.cursor != now.cursor {
            return None;
        }
        match choice {
            None => Some(Step::Escape),
            Some(i) if i >= now.options.len() => None,
            Some(i) if i == now.cursor => Some(Step::Submit(i)),
            Some(i) => Some(Step::Move(i)),
        }
    }

    /// 计算多选提示的下一步动作：逐个对齐复选框状态，全部确认已勾选后再发送回车。
    fn next_multi_step(&self, now: &Screen) -> Option<Step> {
        let old = self.screen.as_ref()?;
        if !old.same_question(now) || !now.multi {
            return None;
        }
        for (i, slot) in now.checked.iter().enumerate() {
            let Some(actual) = *slot else { continue };
            let desired = self.checked.get(i).copied().unwrap_or(false);
            if actual != desired {
                return Some(if now.cursor == i {
                    Step::Toggle(i)
                } else {
                    Step::MoveMulti(i)
                });
            }
        }
        now.checked.contains(&Some(true)).then_some(Step::Submit(0))
    }
}

impl App {
    fn permission_identity(&self, address: &str) -> Option<Identity> {
        if !winc_agent::tree::is_local(address) {
            return None;
        }
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let term = hub.registry().get(address)?;
        let view = self.agents.chat.views.get(address)?;
        let process = ChatProcess::of(term)?;
        if view.target != Some(process)
            || view.phase == super::Phase::Unsure
            || !matches!(hub.state(), winc_agent::ConnectionState::Ready)
        {
            return None;
        }
        let blocked = match term.state() {
            State::Blocked(Some(Kind::Auth)) => return None,
            State::Blocked(_) => Some((term.status_ms, term.status.as_ref()?.msg.clone())),
            _ => None,
        };
        Some(Identity {
            process,
            session: view.session_id.clone(),
            turn: term.turn,
            blocked,
        })
    }

    pub(super) fn open_permissions(&mut self, address: &str) -> bool {
        let prompt = self.chat_blocked(address);
        if !prompt && (self.chat_busy(address) || !self.chat_can_send(address)) {
            return false;
        }
        let Some(identity) = self.permission_identity(address) else {
            return false;
        };
        if !prompt && identity.process.agent != ChatAgent::Codex {
            return false;
        }
        let mut d = Dialog::new(identity.clone());
        let ok = d.request(self, address, if prompt { Step::Read } else { Step::Open });
        if let Some(v) = self.agents.chat.views.get_mut(address) {
            v.picker = None;
            v.find = None;
            v.popup.close();
            v.permissions.seen = prompt.then_some(identity);
            if ok {
                v.permissions.dialog = Some(d);
            } else {
                v.note = Some(t!("agents-chat-disconnected").into());
            }
        }
        self.set_focus(Focus::AgentChat);
        self.request_redraw();
        ok
    }

    pub(super) fn permission_tick(&mut self, now: Instant) -> Option<Instant> {
        let (_, addr) = self.shown_chat()?;
        if self.unseen() || self.presence().is_parked() || self.agents.chat.rewind_dialog.is_some()
        {
            return None;
        }
        let id = self.permission_identity(&addr);
        let view = self.agents.chat.views.get_mut(&addr)?;
        let p = &mut view.permissions;
        let changed = p
            .dialog
            .as_ref()
            .is_some_and(|d| Some(&d.identity) != id.as_ref());
        if changed {
            p.dialog = None;
        }
        let blocked = id.as_ref().is_some_and(|i| i.blocked.is_some());
        if !blocked {
            p.seen = None;
        }
        if blocked && p.seen != id {
            self.open_permissions(&addr);
            return None;
        }
        let due = p.dialog.as_ref().and_then(|d| d.next);
        if changed {
            self.request_redraw();
        }
        let (when, step) = due?;
        if now < when {
            return Some(when);
        }
        let mut dialog = self.shown_chat_view_mut()?.permissions.dialog.take()?;
        dialog.next = None;
        dialog.request(self, &addr, step);
        self.shown_chat_view_mut()?.permissions.dialog = Some(dialog);
        self.request_redraw();
        None
    }

    pub(super) fn permission_response(
        &mut self,
        id: RequestId,
        result: &Result<RpcResponse, String>,
    ) -> bool {
        let Some((address, mut d)) = self.agents.chat.views.iter_mut().find_map(|(a, v)| {
            let (waiting, _) = v.permissions.dialog.as_ref()?.inflight?;
            if waiting != id {
                return None;
            }
            Some((a.clone(), v.permissions.dialog.take()?))
        }) else {
            return false;
        };
        self.request_redraw();
        if self.shown_chat().is_none_or(|(_, shown)| shown != address)
            || self.permission_identity(&address).as_ref() != Some(&d.identity)
            || self.agents.chat.rewind_dialog.is_some()
        {
            return true;
        }
        let (_, step) = d.inflight.take().unwrap();
        let mut current = None;

        match (step, result) {
            (Step::Open, Ok(RpcResponse::Ok)) => d.schedule(Step::Read, 140),
            (Step::Move(i), Ok(RpcResponse::Ok)) => d.schedule(Step::CheckCursor(i), 130),
            (Step::MoveMulti(i), Ok(RpcResponse::Ok)) => d.schedule(Step::CheckMoveMulti(i), 130),
            (Step::Toggle(i), Ok(RpcResponse::Ok)) => {
                let desired = d.checked.get(i).copied().unwrap_or(false);
                d.schedule(Step::CheckToggle(i, desired), 130);
            }
            (Step::Escape, Ok(RpcResponse::Ok)) => return true,
            (Step::Submit(i), Ok(RpcResponse::Ok)) => {
                if d.prompt() {
                    return true;
                }
                d.schedule(Step::After(i), 350);
            }
            (_, Ok(RpcResponse::Read(out))) if out.how == "screen" => {
                let parsed = Screen::parse(&out.text);
                match step {
                    Step::Read => {
                        if let Some(screen) = parsed.filter(|s| s.modes != d.prompt()) {
                            if screen.modes {
                                current = screen
                                    .options
                                    .iter()
                                    .find(|s| s.contains("(current)"))
                                    .and_then(|s| mode(s));
                            }
                            d.sync_screen_state(&screen);
                            d.screen = Some(screen);
                            if d.close_on_load {
                                d.request(self, &address, Step::Verify(None));
                            }
                        } else if d.attempts < 8 {
                            d.attempts += 1;
                            d.schedule(Step::Read, 180);
                        } else {
                            d.fail(t!("agents-perm-error"));
                        }
                    }
                    Step::Verify(_) | Step::CheckCursor(_) => {
                        let (choice, moved) = match step {
                            Step::Verify(i) => (i, false),
                            Step::CheckCursor(i) => (Some(i), true),
                            _ => unreachable!(),
                        };
                        if let Some(next) = d.verify(parsed.as_ref(), choice, moved) {
                            d.request(self, &address, next);
                        } else {
                            d.fail(t!("agents-perm-changed"));
                        }
                    }
                    Step::VerifyMulti => {
                        if let Some(now) = parsed
                            && let Some(next) = d.next_multi_step(&now)
                        {
                            d.screen = Some(now);
                            d.request(self, &address, next);
                        } else {
                            d.fail(t!("agents-perm-changed"));
                        }
                    }
                    Step::CheckMoveMulti(i) => {
                        if let Some(now) = parsed
                            && d.screen.as_ref().is_some_and(|old| old.same_question(&now))
                            && now.cursor == i
                        {
                            d.screen = Some(now);
                            d.request(self, &address, Step::Toggle(i));
                        } else {
                            d.fail(t!("agents-perm-changed"));
                        }
                    }
                    Step::CheckToggle(i, desired) => {
                        if let Some(now) = parsed
                            && d.screen.as_ref().is_some_and(|old| old.same_question(&now))
                        {
                            if now.checked.get(i) == Some(&Some(desired))
                                && let Some(next) = d.next_multi_step(&now)
                            {
                                d.screen = Some(now);
                                d.request(self, &address, next);
                            } else {
                                // 空格未生效时不盲目按回车提交。
                                d.fail(t!("agents-perm-error"));
                            }
                        } else {
                            d.fail(t!("agents-perm-changed"));
                        }
                    }
                    Step::After(i) => {
                        if let Some(screen) = parsed {
                            if d.screen.as_ref().is_some_and(|s| s.same_question(&screen)) {
                                d.fail(t!("agents-perm-error"));
                            } else {
                                // 完全授权等可能额外询问。始终由用户再次选择。
                                d.sync_screen_state(&screen);
                                d.screen = Some(screen);
                                d.selected = None;
                                d.scroll = 0.;
                            }
                        } else if out
                            .text
                            .lines()
                            .any(|line| line.contains("Permission selection requested:"))
                            && (out.text.contains("for shortcuts") || out.text.contains("快捷键"))
                        {
                            let p = &mut self
                                .agents
                                .chat
                                .views
                                .get_mut(&address)
                                .unwrap()
                                .permissions;
                            if let Some(s) = &d.screen
                                && s.modes
                            {
                                p.current = s.options.get(i).and_then(|raw| mode(raw));
                                p.pending = p.current.is_some();
                            }
                            return true;
                        } else {
                            d.fail(t!("agents-perm-error"));
                        }
                    }
                    _ => d.fail(t!("agents-perm-error")),
                }
            }
            _ => d.fail(t!("agents-perm-error")),
        }
        let p = &mut self
            .agents
            .chat
            .views
            .get_mut(&address)
            .unwrap()
            .permissions;
        if current.is_some() {
            p.current = current;
            p.pending = false;
        }
        p.dialog = Some(d);
        true
    }

    pub(super) fn permission_click(&mut self, address: &str, part: ChatPart) {
        use ChatPart::*;
        if part == ReviewPrompt {
            self.open_permissions(address);
            return;
        }
        let Some(mut d) = self
            .agents
            .chat
            .views
            .get_mut(address)
            .and_then(|v| v.permissions.dialog.take())
        else {
            return;
        };
        self.request_redraw();
        if self.permission_identity(address).as_ref() != Some(&d.identity)
            || self.shown_chat().is_none_or(|(_, a)| a != address)
        {
            return;
        }
        if part == PermissionTerminal {
            self.set_agent_chat(address, false);
            return;
        }
        if part == PermissionClose {
            if d.prompt() {
                return;
            }
            if d.error.is_some() {
                // 无法确认原生菜单是否仍在，避免把下一条聊天消息发进菜单。
                self.set_agent_chat(address, false);
                return;
            }
            if d.screen.is_none() && d.busy() {
                d.close_on_load = true;
            }
        }
        if !d.busy() {
            match part {
                PermissionRetry => {
                    d.error = None;
                    d.attempts = 0;
                    d.request(self, address, Step::Read);
                }
                PermissionCancel | PermissionClose if d.screen.is_some() => {
                    d.request(self, address, Step::Verify(None));
                }
                PermissionExpand => {
                    d.expanded = !d.expanded;
                    d.scroll = 0.;
                }
                PermissionOption(i) if d.screen.as_ref().is_some_and(|s| i < s.options.len()) => {
                    if d.is_multi() {
                        if d.screen
                            .as_ref()
                            .is_some_and(|s| s.checked.get(i).is_some_and(Option::is_some))
                            && i < d.checked.len()
                        {
                            d.checked[i] = !d.checked[i];
                            d.focus = Some(i);
                        }
                    } else {
                        d.selected = Some(i);
                    }
                }
                PermissionSubmit if d.is_multi() && d.can_submit() => {
                    d.request(self, address, Step::VerifyMulti);
                }
                PermissionSubmit if !d.is_multi() && d.selected.is_some() => {
                    d.request(self, address, Step::Verify(d.selected));
                }
                _ => {}
            }
        }
        self.agents
            .chat
            .views
            .get_mut(address)
            .unwrap()
            .permissions
            .dialog = Some(d);
    }

    pub(super) fn permission_key(&mut self, key: &Key) -> bool {
        let Some((_, addr)) = self.shown_chat() else {
            return false;
        };
        let Some(d) = self
            .shown_chat_view_mut()
            .and_then(|v| v.permissions.dialog.as_mut())
        else {
            return false;
        };
        let multi = d.is_multi();
        let can_submit = d.can_submit();
        let default_focus = |d: &Dialog| -> Option<usize> {
            let s = d.screen.as_ref()?;
            if s.checked.get(s.cursor).is_some_and(Option::is_some) {
                Some(s.cursor)
            } else {
                s.checked.iter().position(Option::is_some)
            }
        };
        match key {
            Key::Named(NamedKey::Escape) => self.permission_click(&addr, ChatPart::PermissionClose),
            Key::Named(NamedKey::Enter) if can_submit => {
                self.permission_click(&addr, ChatPart::PermissionSubmit)
            }
            Key::Named(NamedKey::Space) if multi && !d.busy() => {
                if let Some(focus) = d.focus.or_else(|| default_focus(d)) {
                    d.focus = Some(focus);
                    self.permission_click(&addr, ChatPart::PermissionOption(focus));
                }
            }
            Key::Character(s) if multi && s == " " && !d.busy() => {
                if let Some(focus) = d.focus.or_else(|| default_focus(d)) {
                    d.focus = Some(focus);
                    self.permission_click(&addr, ChatPart::PermissionOption(focus));
                }
            }
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) if !d.busy() => {
                if let Some(screen) = &d.screen {
                    if multi {
                        let toggleable: Vec<usize> = screen
                            .checked
                            .iter()
                            .enumerate()
                            .filter_map(|(i, c)| c.is_some().then_some(i))
                            .collect();
                        if !toggleable.is_empty() {
                            let cur = d
                                .focus
                                .or_else(|| {
                                    toggleable.contains(&screen.cursor).then_some(screen.cursor)
                                })
                                .and_then(|f| toggleable.iter().position(|&i| i == f));
                            let next = match cur {
                                None => {
                                    if *key == NamedKey::ArrowUp {
                                        toggleable.len() - 1
                                    } else {
                                        0
                                    }
                                }
                                Some(idx) => {
                                    if *key == NamedKey::ArrowUp {
                                        (idx + toggleable.len() - 1) % toggleable.len()
                                    } else {
                                        (idx + 1) % toggleable.len()
                                    }
                                }
                            };
                            d.focus = Some(toggleable[next]);
                            d.reveal = true;
                            self.request_redraw();
                        }
                    } else {
                        let count = screen.options.len();
                        let i = d.selected.map_or(screen.cursor, |i| {
                            if *key == NamedKey::ArrowUp {
                                (i + count - 1) % count
                            } else {
                                (i + 1) % count
                            }
                        });
                        d.selected = Some(i);
                        d.reveal = true;
                        self.request_redraw();
                    }
                }
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
impl App {
    pub(in crate::app) fn permission_reply_for_test(&mut self, screen: Option<&str>) {
        let id = self.agents_hub().borrow().sent_requests_for_test().len() as u64;
        let result = screen.map_or(RpcResponse::Ok, |s| {
            RpcResponse::Read(winc_agent::ReadOutput {
                text: s.to_owned(),
                complete: true,
                how: "screen".into(),
            })
        });
        assert!(self.permission_response(id, &Ok(result)));
        self.permission_tick(Instant::now() + Duration::from_secs(1));
    }

    pub(in crate::app) fn permission_tick_for_test(&mut self) {
        self.permission_tick(Instant::now());
    }
}
