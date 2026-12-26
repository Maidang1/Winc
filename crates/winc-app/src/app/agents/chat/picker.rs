//! 输入栏的可搜索菜单。查询、滚动和选中项只属于这一次打开的菜单，和消息草稿分开。
use super::{
    App, ChatPart, ChatView, Focus, Key, NamedKey, Rect, RequestId, TextField, UserEvent, composer,
    controls,
};
use winc_agent::transcript::catalog::{Model, codex_models};

use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Model,
    Effort,
    History,
    Commands,
}

impl Kind {
    pub(crate) fn button(self) -> ChatPart {
        match self {
            Self::Model => ChatPart::ModelMenu,
            Self::Effort => ChatPart::EffortMenu,
            Self::Commands => ChatPart::Commands,
            Self::History => ChatPart::History,
        }
    }
}

pub(crate) enum Action {
    Command(String),
    Terminal(&'static str),
    Draft(String),
    Menu(Kind),
}

pub(crate) struct Entry {
    pub(crate) title: String,
    pub(crate) id: String,
    pub(crate) detail: String,
    pub(crate) checked: bool,
    pub(super) action: Action,
}

impl Entry {
    fn new(title: &str, action: Action) -> Self {
        Self {
            title: title.to_owned(),
            id: String::new(),
            detail: String::new(),
            checked: false,
            action,
        }
    }
}

pub(crate) struct Picker {
    pub(crate) kind: Kind,
    pub(crate) field: TextField,
    pub(crate) rows: Vec<Entry>,
    pub(crate) matches: Vec<usize>,
    pub(crate) selected: usize,
    pub(crate) bounds: Rect,
    pub(crate) scroll: f32,
    pub(crate) max_scroll: f32,
    pub(crate) reveal: bool,
    pub(crate) loading: bool,
}

impl Picker {
    fn new(kind: Kind, rows: Vec<Entry>) -> Self {
        let selected = rows.iter().position(|r| r.checked).unwrap_or(0);
        Self {
            kind,
            field: TextField::default(),
            matches: (0..rows.len()).collect(),
            rows,
            selected,
            bounds: Rect::default(),
            scroll: 0.0,
            max_scroll: 0.0,
            reveal: true,
            loading: false,
        }
    }

    pub(crate) fn filter(&mut self) {
        let q = self.field.text().trim().to_lowercase();
        self.matches = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                q.is_empty()
                    || [&r.title, &r.id, &r.detail]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&q))
                    || matches!(&r.action,Action::Draft(text) if text.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect();
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = true;
    }
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) models: Vec<Model>,
    pending: Option<Receiver<Vec<Model>>>,
    loaded: bool,
    context_end: Option<u64>,
    requested_model: Option<(RequestId, String)>,
    requested_effort: Option<(RequestId, String)>,
}

impl Catalog {
    // hc 只确认按键已送达。等 Codex 写入下一轮 turn_context，再用真实值覆盖选择。
    pub(super) fn requested(&mut self, id: RequestId, command: &str) {
        if let Some(level) = command.strip_prefix("/model --reasoning=") {
            self.requested_effort = Some((id, level.to_owned()));
        } else if let Some(model) = command.strip_prefix("/model ")
            && self.models.iter().any(|m| m.id == model)
        {
            self.requested_model = Some((id, model.to_owned()));
            self.requested_effort = None;
        }
    }

    pub(super) fn failed(&mut self, id: RequestId) {
        for choice in [&mut self.requested_model, &mut self.requested_effort] {
            if choice.as_ref().is_some_and(|(pending, _)| *pending == id) {
                *choice = None;
            }
        }
    }

    pub(super) fn observe_context(&mut self, end: Option<u64>) -> bool {
        if end == self.context_end {
            return false;
        }
        self.context_end = end;
        self.requested_model = None;
        self.requested_effort = None;
        true
    }

    pub(crate) fn model_pending(&self) -> bool {
        self.requested_model.is_some()
    }

    pub(crate) fn effort_pending(&self) -> bool {
        self.requested_effort.is_some()
    }
}

impl ChatView {
    pub(crate) fn selected_model(&self) -> Option<&str> {
        self.catalog
            .requested_model
            .as_ref()
            .map(|(_, s)| s.as_str())
            .or(self.meta.model.as_deref())
    }

    pub(crate) fn selected_effort(&self) -> Option<&str> {
        if let Some((_, level)) = &self.catalog.requested_effort {
            return Some(level);
        }
        if !self.catalog.model_pending()
            && let Some(level) = self.meta.effort.as_deref()
        {
            return Some(level);
        }
        self.current_model()?.default_effort.as_deref()
    }

    pub(crate) fn current_model(&self) -> Option<&Model> {
        let id = self.selected_model()?;
        self.catalog.models.iter().find(|m| m.id == id)
    }

    fn model_rows(&self, kind: Kind) -> Vec<Entry> {
        if kind == Kind::Effort {
            let fallback = ["low", "medium", "high", "xhigh"];
            let levels: Vec<_> = self
                .current_model()
                .filter(|m| !m.efforts.is_empty())
                .map(|m| m.efforts.iter().map(String::as_str).collect())
                .unwrap_or_else(|| fallback.to_vec());
            let current = self.selected_effort();
            return levels
                .into_iter()
                .map(|level| {
                    let mut row = Entry::new(
                        controls::effort_label(level),
                        Action::Command(format!("/model --reasoning={level}")),
                    );
                    row.checked = current == Some(level);
                    row.id = level.to_owned();
                    row
                })
                .collect();
        }
        let mut rows: Vec<_> = self
            .catalog
            .models
            .iter()
            .map(|m| {
                let mut row = Entry::new(&m.label, Action::Command(format!("/model {}", m.id)));
                row.checked = Some(m.id.as_str()) == self.selected_model();
                if m.id != m.label {
                    row.id.clone_from(&m.id);
                }
                row.detail.clone_from(&m.description);
                row
            })
            .collect();
        if rows.is_empty()
            && let Some(id) = self.meta.model.as_deref()
        {
            let mut row = Entry::new(
                &winc_agent::transcript::format_model_name(id),
                Action::Terminal("/model"),
            );
            row.checked = true;
            row.id = id.to_owned();
            rows.push(row);
        }
        rows
    }

    pub(super) fn receive_catalog(&mut self) -> bool {
        let Some(rx) = &self.catalog.pending else {
            return false;
        };
        let models = match rx.try_recv() {
            Ok(list) => list,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        self.catalog.pending = None;
        self.catalog.loaded = true;
        if !models.is_empty() && self.catalog.models == models {
            return false;
        }
        self.catalog.models = models;
        if let Some(kind) = self.picker.as_ref().map(|p| p.kind)
            && matches!(kind, Kind::Model | Kind::Effort)
        {
            let mut next = Picker::new(kind, self.model_rows(kind));
            if let Some(old) = self.picker.take() {
                next.field = old.field;
                next.bounds = old.bounds;
                next.scroll = old.scroll;
                if !next.field.text().is_empty() {
                    next.filter();
                }
            }
            self.picker = Some(next);
        }
        true
    }
}

impl App {
    pub(super) fn load_chat_catalog(&mut self, address: &str, refresh: bool) {
        let Some(view) = self.agents.chat.views.get(address) else {
            return;
        };
        if view.catalog.pending.is_some() || (!refresh && view.catalog.loaded) {
            return;
        }
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        let cwd = self.chat_cwd(address);
        let session = view.session_path();
        let pid = self.chat_process(address).and_then(|t| t.pid);
        let (tx, rx) = mpsc::channel();
        self.agents
            .chat
            .views
            .get_mut(address)
            .unwrap()
            .catalog
            .pending = Some(rx);
        winc_editor::background::spawn_blocking(move || {
            let _ = tx.send(codex_models(session.as_deref(), pid, cwd.as_deref()));
            let _ = proxy.send_event(UserEvent::Agents);
        });
    }

    pub(super) fn toggle_chat_picker(&mut self, address: &str, kind: Kind) {
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        view.popup.close();
        if view.picker.take().is_some_and(|p| p.kind == kind) {
            self.request_redraw();
            return;
        }
        let rows = match kind {
            Kind::Model | Kind::Effort => view.model_rows(kind),
            Kind::History => composer::recent_prompts(view, 100)
                .into_iter()
                .map(|prompt| {
                    let title = composer::one_line_preview(&prompt);
                    Entry::new(&title, Action::Draft(prompt))
                })
                .collect(),
            Kind::Commands => composer::codex_commands(),
        };
        let mut picker = Picker::new(kind, rows);
        if matches!(kind, Kind::Model | Kind::Effort) {
            self.load_chat_catalog(address, true);
        }
        let view = self.agents.chat.views.get_mut(address).unwrap();
        picker.loading = matches!(kind, Kind::Model | Kind::Effort)
            && view.catalog.pending.is_some()
            && view.catalog.models.is_empty();
        view.picker = Some(picker);
        self.set_focus(Focus::AgentChat);
        self.reset_blink();
        self.request_redraw();
    }

    pub(super) fn choose_chat_entry(&mut self, address: &str, index: usize) {
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        let Some(mut picker) = view.picker.take() else {
            return;
        };
        if !picker.matches.contains(&index) {
            return;
        }
        let row = picker.rows.swap_remove(index);
        if row.checked {
            self.request_redraw();
            return;
        }
        match row.action {
            Action::Command(cmd) => {
                self.send_chat_command(address, &cmd);
            }
            Action::Terminal(cmd) => {
                self.open_codex_command(address, cmd);
            }
            Action::Draft(text) => {
                view.field.select_all();
                view.field.insert(&text);
                view.active_cite_note = None;
                self.reset_blink();
            }
            Action::Menu(kind) => self.toggle_chat_picker(address, kind),
        }
        self.request_redraw();
    }

    pub(super) fn open_codex_command(&mut self, address: &str, cmd: &str) -> bool {
        if cmd == "/permissions" {
            return self.open_permissions(address);
        }
        if !self.send_chat_command(address, cmd) {
            return false;
        }
        self.set_agent_chat(address, false);
        true
    }

    pub(super) fn chat_picker_key(&mut self, key: &Key) -> bool {
        let Some((_, addr)) = self.shown_chat() else {
            return false;
        };
        let Some(view) = self.agents.chat.views.get_mut(&addr) else {
            return false;
        };
        let Some(p) = &mut view.picker else {
            return false;
        };
        let n = p.matches.len();
        match key {
            Key::Named(NamedKey::Escape) => view.picker = None,
            Key::Named(NamedKey::ArrowUp | NamedKey::ArrowDown) => {
                if n != 0 {
                    p.selected = if *key == NamedKey::ArrowUp {
                        (p.selected + n - 1) % n
                    } else {
                        (p.selected + 1) % n
                    };
                    p.reveal = true;
                }
            }
            Key::Named(NamedKey::Enter | NamedKey::Tab) => {
                if let Some(&i) = p.matches.get(p.selected) {
                    self.choose_chat_entry(&addr, i);
                }
            }
            Key::Named(NamedKey::PageDown | NamedKey::PageUp) => {
                let step = (p.bounds.h / 52.).max(1.) as usize;
                p.selected = if *key == NamedKey::PageDown {
                    (p.selected + step).min(n.saturating_sub(1))
                } else {
                    p.selected.saturating_sub(step)
                };
                p.reveal = true;
            }
            _ => return p.kind == Kind::Effort,
        }
        self.request_redraw();
        true
    }

    /// 右键先把建议放到输入框，供编辑；不会发送。
    pub(in crate::app) fn edit_chat_suggestion(&mut self, x: f32, y: f32) -> bool {
        if !self.over_chat(x, y) {
            return false;
        }
        let Some((
            _,
            crate::app::agents::AgentTarget::Chat {
                address,
                part: ChatPart::Suggestion(i),
            },
        )) = self
            .hits
            .agents
            .iter()
            .rev()
            .find(|(r, _)| r.contains(x, y))
        else {
            return false;
        };
        let Some(suggestion) = self.chat_suggestions(address).into_iter().nth(*i) else {
            return false;
        };
        if let Some(view) = self.agents.chat.views.get_mut(address) {
            view.active_cite_note = None;
            view.field.insert(&suggestion.prompt);
            view.popup.close();
        }
        self.set_focus(Focus::AgentChat);
        self.reset_blink();
        self.request_redraw();
        true
    }

    pub(in crate::app) fn dismiss_outside_chat_picker(&mut self) {
        let (x, y) = self.pointer.mouse;
        let Some(p) = self.shown_chat_view().and_then(|v| v.picker.as_ref()) else {
            return;
        };
        let same_button = self.hits.agents.iter().any(|(r, target)| {
            r.contains(x, y)
                && matches!(target,
                crate::app::agents::AgentTarget::Chat { part, .. } if *part == p.kind.button())
        });
        if p.bounds.contains(x, y) || same_button {
            return;
        }
        if let Some(v) = self.shown_chat_view_mut() {
            v.picker = None;
        }
        self.request_redraw();
    }
}

#[cfg(test)]
impl App {
    pub(in crate::app) fn use_test_catalog(&mut self, models: Vec<Model>) {
        let target = self.chat_process("t66");
        let view = self.shown_chat_view_mut().unwrap();
        view.target = target;
        view.meta.model = Some(models[0].id.clone());
        view.catalog.models = models;
        view.meta.effort = Some("high".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_choices_follow_new_model_and_clear_on_error_or_next_turn() {
        let mut view = ChatView::default();
        view.meta.model = Some("old".into());
        view.meta.effort = Some("high".into());
        view.catalog.models.push(Model {
            id: "new".into(),
            label: "New".into(),
            description: String::new(),
            default_effort: Some("low".into()),
            efforts: vec!["low".into(), "medium".into()],
        });
        view.catalog.observe_context(Some(100));
        view.catalog.requested(1, "/model new");
        assert_eq!(view.selected_model(), Some("new"));
        assert_eq!(view.selected_effort(), Some("low"));
        assert_eq!(view.model_rows(Kind::Effort).len(), 2);
        view.catalog.requested(2, "/model --reasoning=medium");
        view.catalog.failed(2);
        assert_eq!(view.selected_effort(), Some("low"));
        view.catalog.failed(1);
        assert_eq!(view.selected_model(), Some("old"));
        assert_eq!(view.selected_effort(), Some("high"));
        view.catalog.requested(3, "/model new");
        view.catalog.requested(4, "/model --reasoning=medium");
        view.catalog.failed(1);
        assert!(!view.catalog.observe_context(Some(100)));
        assert_eq!(view.selected_model(), Some("new"));
        assert_eq!(view.selected_effort(), Some("medium"));
        assert!(view.catalog.observe_context(Some(200)));
        assert_eq!(view.selected_model(), Some("old"));
        assert!(!view.catalog.effort_pending());
    }
}
