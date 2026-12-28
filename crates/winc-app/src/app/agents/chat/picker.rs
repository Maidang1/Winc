//! 输入栏的可搜索菜单。查询、滚动和选中项只属于这一次打开的菜单，和消息草稿分开。
use super::{
    App, ChatPart, ChatView, Focus, Key, NamedKey, Rect, RequestId, TextField, UserEvent, composer,
    controls,
};
use winc_agent::transcript::{
    ChatAgent,
    catalog::{
        self, Model,
        opencode::{self, Selection},
        valid_id,
    },
};

use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Model,
    Effort,
    History,
    Archive,
    Timeline,
    Commands,
}

impl Kind {
    pub(crate) fn button(self) -> ChatPart {
        match self {
            Self::Model => ChatPart::ModelMenu,
            Self::Effort => ChatPart::EffortMenu,
            Self::Commands => ChatPart::Commands,
            Self::History | Self::Timeline | Self::Archive => ChatPart::History,
        }
    }
}

pub(crate) enum Action {
    Archive(super::history::HistoryAction),
    Jump(std::sync::Arc<winc_agent::transcript::ChatItem>),
    Earlier,
    Command(String),
    OpenCode(Selection),
    Current,
    Rewind,
    Draft(String),
    Prefix(String),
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
    pub(crate) agent: ChatAgent,
}

impl Picker {
    pub(super) fn new(agent: ChatAgent, kind: Kind, rows: Vec<Entry>) -> Self {
        let selected = rows.iter().position(|r| r.checked).unwrap_or(0);
        Self {
            agent,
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
        if self.kind == Kind::Archive {
            self.matches.clear();
            self.loading = true;
            self.selected = 0;
            self.scroll = 0.;
            self.reveal = true;
            return;
        }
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
                    || matches!(&r.action,Action::Jump(item) if matches!(item.as_ref(),winc_agent::transcript::ChatItem::User(text) if text.to_lowercase().contains(&q)))
            })
            .map(|(i, _)| i)
            .collect();
        self.selected = 0;
        self.scroll = 0.0;
        self.reveal = true;
    }
}

type CatalogData = (
    Vec<Model>,
    Vec<String>,
    super::commands::Commands,
    Option<Selection>,
);

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) models: Vec<Model>,
    pub(super) mentions: Vec<String>,
    pub(super) commands: super::commands::Commands,
    pending: Option<Receiver<CatalogData>>,
    selected: Option<Selection>,
    switching: Option<Receiver<Option<Selection>>>,
    loaded_at: Option<std::time::Instant>,
    agent: Option<ChatAgent>,
    requested_at: Option<std::time::Instant>,
    context_end: Option<u64>,
    requested_model: Option<(RequestId, String)>,
    requested_effort: Option<(RequestId, String)>,
}

impl Catalog {
    // 只临时显示已请求的值。下一轮元数据、失败或超时都会解除。
    pub(super) fn requested(&mut self, id: RequestId, command: &str) {
        if let Some((_, level)) = command
            .split_once(" --reasoning=")
            .or_else(|| command.split_once("/effort "))
            .or_else(|| command.split_once("/thinking "))
        {
            self.requested_effort = Some((id, level.to_owned()));
        } else if let Some((_, model)) = command.split_once(' ') {
            self.requested_model = Some((id, model.to_owned()));
            self.requested_effort = None;
        }
        self.requested_at = Some(std::time::Instant::now());
    }

    pub(super) fn expire(&mut self, now: std::time::Instant) -> bool {
        if self
            .requested_at
            .is_some_and(|at| now.duration_since(at).as_secs() >= 10)
        {
            self.requested_at = None;
            self.requested_model = None;
            self.requested_effort = None;
            return true;
        }
        false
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

    pub(crate) fn switching(&self) -> bool {
        self.switching.is_some()
    }

    pub(crate) fn model_pending(&self) -> bool {
        self.switching() || self.requested_model.is_some()
    }

    pub(crate) fn effort_pending(&self) -> bool {
        self.requested_effort.is_some()
    }
}

fn timeline_rows(view: &ChatView) -> Vec<Entry> {
    let mut rows = Vec::new();
    if view.truncated {
        rows.push(Entry::new(
            winc_i18n::t!("agents-chat-earlier"),
            Action::Earlier,
        ));
    }
    for row in &view.rows {
        let winc_agent::transcript::ChatItem::User(text) = row.item.as_ref() else {
            continue;
        };
        let mut entry = Entry::new(
            &composer::one_line_preview(text),
            Action::Jump(row.item.clone()),
        );
        entry.id = row.meta.timestamp_ms.map_or_else(String::new, |ms| {
            let (_, m, d, h, min, _) = crate::system::local_time_at(ms / 1000);
            format!("{m:02}/{d:02} {h:02}:{min:02}")
        });

        rows.push(entry);
    }
    rows
}

impl ChatView {
    pub(super) fn update_timeline(&mut self) {
        if self
            .picker
            .as_ref()
            .is_some_and(|p| p.kind == Kind::Timeline)
        {
            let rows = timeline_rows(self);
            if let Some(picker) = &mut self.picker {
                let selected = picker
                    .matches
                    .get(picker.selected)
                    .and_then(|i| picker.rows.get(*i))
                    .and_then(|entry| match &entry.action {
                        Action::Jump(item) => Some(item.clone()),
                        _ => None,
                    });
                let scroll = picker.scroll;
                picker.rows = rows;
                picker.loading = false;
                picker.filter();
                if let Some(item)=selected && let Some(i)=picker.matches.iter().position(|i|matches!(&picker.rows[*i].action,Action::Jump(current) if std::sync::Arc::ptr_eq(current,&item))) {
                    picker.selected=i;
                    picker.scroll=scroll;
                    picker.reveal=false;
                }
            }
        }
    }

    pub(crate) fn can_select_model(&self, agent: ChatAgent) -> bool {
        controls::model_command(agent).is_some()
            || (agent == ChatAgent::OpenCode
                && self.catalog.selected.is_some()
                && !self.catalog.switching())
    }

    pub(crate) fn selected_model(&self) -> Option<&str> {
        if let Some(choice) = &self.catalog.selected {
            return Some(&choice.model);
        }
        self.catalog
            .requested_model
            .as_ref()
            .map(|(_, s)| s.as_str())
            .or(self.meta.model.as_deref())
    }

    pub(crate) fn selected_effort(&self) -> Option<&str> {
        if let Some(choice) = &self.catalog.selected {
            return choice.variant.as_deref();
        }
        if let Some((_, level)) = &self.catalog.requested_effort {
            return Some(level);
        }
        if !self.catalog.model_pending()
            && let Some(level) = self.meta.effort.as_deref()
        {
            return Some(level);
        }
        let model = self.current_model()?;
        if self.catalog.agent == Some(ChatAgent::Antigravity)
            && let Some((base, level)) = self.selected_model()?.rsplit_once('-')
            && model.id == base
            && model.efforts.iter().any(|e| e == level)
        {
            return Some(level);
        }
        model.default_effort.as_deref()
    }

    pub(crate) fn current_model(&self) -> Option<&Model> {
        let id = self.selected_model()?;
        let models = &self.catalog.models;
        if let Some(m) = models.iter().find(|m| m.id.eq_ignore_ascii_case(id)) {
            return Some(m);
        }
        match self.catalog.agent? {
            ChatAgent::Pi | ChatAgent::Omp => {
                let mut matches = models
                    .iter()
                    .filter(|m| m.id.split_once('/').is_some_and(|(_, name)| name == id));
                let first = matches.next()?;
                matches.next().is_none().then_some(first)
            }
            ChatAgent::Antigravity => models.iter().find(|m| {
                m.label.eq_ignore_ascii_case(id)
                    || m.efforts.iter().any(|lv| id == format!("{}-{lv}", m.id))
            }),
            ChatAgent::Claude => models.iter().find(|m| {
                m.description == id
                    || (id.starts_with("claude-") && id.split('-').nth(1) == Some(m.id.as_str()))
            }),
            _ => None,
        }
    }

    pub(crate) fn has_efforts(&self, agent: ChatAgent) -> bool {
        match agent {
            ChatAgent::OpenCode => {
                self.catalog.selected.is_some()
                    && self.current_model().is_some_and(|m| !m.efforts.is_empty())
            }
            ChatAgent::Codex => self.selected_model().is_some_and(valid_id),
            ChatAgent::Antigravity => self
                .current_model()
                .map_or(self.selected_effort().is_some(), |m| !m.efforts.is_empty()),
            _ => true,
        }
    }

    fn model_rows(&self, agent: ChatAgent, kind: Kind) -> Vec<Entry> {
        if agent == ChatAgent::OpenCode {
            let Some(current) = &self.catalog.selected else {
                return vec![];
            };
            if kind == Kind::Effort {
                let Some(model) = self.current_model().filter(|m| !m.efforts.is_empty()) else {
                    return vec![];
                };
                return std::iter::once(None)
                    .chain(model.efforts.iter().cloned().map(Some))
                    .map(|variant| {
                        let next = Selection {
                            model: current.model.clone(),
                            variant: variant.clone(),
                        };
                        let label = variant.as_deref().map_or_else(
                            || winc_i18n::t!("agents-chat-effort-default"),
                            controls::effort_label,
                        );
                        let mut entry = Entry::new(label, Action::OpenCode(next));
                        entry.checked = current.variant == variant;
                        entry.id = variant.unwrap_or_default();
                        entry
                    })
                    .collect();
            }
            return self
                .catalog
                .models
                .iter()
                .map(|m| {
                    let variant = current.variant.clone().filter(|v| m.efforts.contains(v));
                    let mut entry = Entry::new(
                        &m.label,
                        Action::OpenCode(Selection {
                            model: m.id.clone(),
                            variant,
                        }),
                    );
                    entry.id = m.id.clone();
                    entry.checked = m.id == current.model;
                    entry
                })
                .collect();
        }
        let Some(prefix) = controls::model_command(agent) else {
            return vec![];
        };
        if kind == Kind::Effort {
            if !self.has_efforts(agent) {
                return vec![];
            }
            let levels: Vec<_> = self
                .current_model()
                .filter(|m| !m.efforts.is_empty())
                .map(|m| m.efforts.iter().map(String::as_str).collect())
                .unwrap_or_else(|| controls::levels(agent).to_vec());
            return levels
                .into_iter()
                .filter(|lv| valid_id(lv))
                .map(|level| {
                    let command = match agent {
                        ChatAgent::Codex => format!(
                            "/model {} --reasoning={level}",
                            self.selected_model().unwrap()
                        ),
                        ChatAgent::Pi => format!("/thinking {level}"),
                        _ => format!("/effort {level}"),
                    };
                    let mut row =
                        Entry::new(controls::effort_label(level), Action::Command(command));
                    row.checked = self.selected_effort() == Some(level);
                    row.id = level.to_owned();
                    row
                })
                .collect();
        }
        let aliases;
        let models = if agent == ChatAgent::Claude && self.catalog.models.is_empty() {
            aliases = catalog::claude_aliases();
            &aliases
        } else {
            &self.catalog.models
        };
        let checked = self
            .current_model()
            .map(|m| m.id.as_str())
            .or(self.selected_model());
        let mut rows: Vec<_> = models
            .iter()
            .map(|m| {
                let mut id = m.id.clone();
                if agent == ChatAgent::Antigravity
                    && !m.efforts.is_empty()
                    && let Some(lv) = self
                        .selected_effort()
                        .filter(|lv| m.efforts.iter().any(|e| e == lv))
                        .or(m.default_effort.as_deref())
                {
                    id = format!("{id}-{lv}");
                }
                let mut row = Entry::new(&m.label, Action::Command(format!("{prefix} {id}")));
                row.checked = checked == Some(m.id.as_str());
                if id != m.label {
                    row.id = id;
                }
                row.detail.clone_from(&m.description);
                row
            })
            .collect();
        if !rows.iter().any(|r| r.checked)
            && let Some(id) = self.selected_model()
        {
            let mut row = Entry::new(
                &winc_agent::transcript::format_model_name(id),
                Action::Current,
            );
            row.id = id.to_owned();
            row.checked = true;
            rows.push(row);
        }
        rows
    }

    pub(super) fn receive_catalog(&mut self) -> bool {
        if let Some(rx) = &self.catalog.switching {
            let result = match rx.try_recv() {
                Ok(result) => result,
                Err(TryRecvError::Disconnected) => None,
                Err(TryRecvError::Empty) => return false,
            };
            self.catalog.switching = None;
            if let Some(choice) = result {
                self.catalog.selected = Some(choice);
            } else {
                self.note = Some(winc_i18n::t!("agents-chat-opencode-switch-failed").to_owned());
                self.catalog.loaded_at = None;
                self.next = None;
            }
            return true;
        }
        let Some(rx) = &self.catalog.pending else {
            return false;
        };
        let (models, mentions, commands, selection) = match rx.try_recv() {
            Ok(list) => list,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Default::default(),
        };
        let updated = self.catalog.commands != commands || self.catalog.mentions != mentions;
        self.catalog.commands = commands;
        if updated
            && let Some(picker) = &mut self.picker
            && picker.kind == Kind::Commands
        {
            picker.rows = composer::commands(picker.agent, &self.catalog.commands);
            picker.filter();
        }
        self.catalog.mentions = mentions;
        self.catalog.pending = None;
        self.catalog.loaded_at = Some(std::time::Instant::now());
        let same_selection = self.catalog.selected == selection;
        self.catalog.selected = selection;
        if same_selection
            && self.catalog.models == models
            && !self
                .picker
                .as_ref()
                .is_some_and(|p| p.loading && matches!(p.kind, Kind::Model | Kind::Effort))
        {
            return updated;
        }
        self.catalog.models = models;
        if let Some(kind) = self.picker.as_ref().map(|p| p.kind)
            && matches!(kind, Kind::Model | Kind::Effort)
        {
            let agent = self.picker.as_ref().unwrap().agent;
            let mut next = Picker::new(agent, kind, self.model_rows(agent, kind));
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
    fn shared_opencode(&self, address: &str) -> Option<String> {
        let view = self.agents.chat.views.get(address)?;
        let id = view.session_id.as_deref()?;
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let term = hub.registry().get(address)?;
        let fg = term.foreground.as_ref()?;
        (winc_agent::tree::is_local(address)
            && fg.pid.is_some()
            && view.target.is_some()
            && super::ChatProcess::of(term) == view.target
            && opencode::shared_session(id, &fg.argv))
        .then(|| id.to_owned())
    }

    fn switch_opencode(&mut self, address: &str, next: Selection) {
        if self.chat_busy(address) || !self.chat_can_send(address) {
            return;
        }
        let Some(id) = self.shared_opencode(address) else {
            return;
        };
        let Some(dir) = self.chat_cwd(address) else {
            return;
        };
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        let view = self.agents.chat.views.get_mut(address).unwrap();
        let Some(old) = view.catalog.selected.clone() else {
            return;
        };
        if view.catalog.switching()
            || view
                .outgoing
                .iter()
                .any(|o| !matches!(o.stage, super::Stage::Sent(_)))
            || !view.catalog.models.iter().any(|m| {
                m.id == next.model && next.variant.as_ref().is_none_or(|v| m.efforts.contains(v))
            })
        {
            return;
        }
        // 丢弃选择器打开时启动的刷新，不能让旧请求盖掉写后回读。
        view.catalog.pending = None;
        let (tx, rx) = mpsc::channel();
        view.catalog.switching = Some(rx);
        view.note = None;
        winc_editor::background::spawn_blocking(move || {
            let _ = tx.send(opencode::switch(&dir, &id, &old, &next));
            let _ = proxy.send_event(UserEvent::Agents);
        });
    }

    pub(super) fn load_chat_catalog(&mut self, address: &str, refresh: bool) {
        if !winc_agent::tree::is_local(address) {
            return;
        }
        let Some(view) = self.agents.chat.views.get(address) else {
            return;
        };
        let Some(agent) = self.chat_agent(address) else {
            return;
        };
        if agent == ChatAgent::Antigravity && !refresh {
            return;
        }
        if view.catalog.switching()
            || view.catalog.pending.is_some()
            || view.catalog.loaded_at.is_some_and(|at| match agent {
                ChatAgent::OpenCode => !refresh && at.elapsed().as_secs() < 60,
                ChatAgent::Antigravity => at.elapsed().as_secs() < 30,
                _ => !refresh,
            })
        {
            return;
        }
        let Some(proxy) = self.link.proxy.clone() else {
            return;
        };
        let cwd = self.chat_cwd(address);
        let session = view.session_path();
        let oc_session = if agent == ChatAgent::OpenCode {
            self.shared_opencode(address)
        } else {
            None
        };
        let pid = self.chat_process(address).and_then(|t| t.pid);
        let (tx, rx) = mpsc::channel();
        let catalog = &mut self.agents.chat.views.get_mut(address).unwrap().catalog;
        catalog.agent = Some(agent);
        catalog.pending = Some(rx);
        winc_editor::background::spawn_blocking(move || {
            let mentions = composer::mention_names(agent, cwd.as_deref(), session.as_deref());
            let (models, selection) = if agent == ChatAgent::OpenCode {
                oc_session
                    .as_deref()
                    .zip(cwd.as_deref())
                    .and_then(|(id, dir)| opencode::load(dir, id))
                    .map(|(m, c)| (m, Some(c)))
                    .unwrap_or_default()
            } else {
                (
                    catalog::models(agent, session.as_deref(), pid, cwd.as_deref()),
                    None,
                )
            };
            let _ = tx.send((
                models,
                mentions,
                super::commands::discover(agent, cwd.as_deref(), session.as_deref()),
                selection,
            ));
            let _ = proxy.send_event(UserEvent::Agents);
        });
    }

    pub(in crate::app) fn toggle_chat_picker(&mut self, address: &str, kind: Kind) {
        if kind == Kind::Archive {
            self.open_agent_history(address);
            return;
        }
        let Some(agent) = self.chat_agent(address) else {
            return;
        };
        if matches!(kind, Kind::Model | Kind::Effort)
            && (self.chat_busy(address)
                || !self
                    .agents
                    .chat
                    .views
                    .get(address)
                    .is_some_and(|v| v.can_select_model(agent)))
        {
            return;
        }
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        view.popup.close();
        if view.picker.take().is_some_and(|p| p.kind == kind) {
            self.request_redraw();
            return;
        }
        let rows = match kind {
            Kind::Model | Kind::Effort => view.model_rows(agent, kind),
            Kind::History => composer::recent_prompts(view, 100)
                .into_iter()
                .map(|prompt| {
                    let title = composer::one_line_preview(&prompt);
                    Entry::new(&title, Action::Draft(prompt))
                })
                .collect(),
            Kind::Archive => Vec::new(),
            Kind::Commands => composer::commands(agent, &view.catalog.commands),
            Kind::Timeline => timeline_rows(view),
        };
        let mut picker = Picker::new(agent, kind, rows);
        if matches!(kind, Kind::Model | Kind::Effort | Kind::Commands) {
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
        let agent = self.chat_agent(address);
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        let Some(mut picker) = view.picker.take() else {
            return;
        };
        if agent != Some(picker.agent) || !picker.matches.contains(&index) {
            return;
        }
        let row = picker.rows.swap_remove(index);
        if row.checked {
            self.request_redraw();
            return;
        }
        match row.action {
            Action::Archive(action) => self.choose_agent_history(address, action),
            Action::OpenCode(choice) => self.switch_opencode(address, choice),
            Action::Command(cmd) => {
                self.send_chat_command(address, &cmd);
            }
            Action::Jump(item) => {
                if let Some(index) = view
                    .rows
                    .iter()
                    .position(|r| std::sync::Arc::ptr_eq(&item, &r.item))
                {
                    view.reveal_row(index);
                    view.pending_jump = Some((std::sync::Arc::as_ptr(&item) as usize, 0.));
                    view.stick = false;
                }
            }
            Action::Earlier => {
                view.request_earlier = true;
                view.next = None;
                view.stick = false;
                picker.rows.clear();
                picker.matches.clear();
                picker.loading = true;
                view.picker = Some(picker);
            }
            Action::Current => {}
            Action::Prefix(prefix) => {
                let draft = view.field.text();
                let body = if prefix.starts_with("/loop ") || prefix == "/goal " {
                    draft.split_whitespace().collect::<Vec<_>>().join(" ")
                } else {
                    draft.to_owned()
                };
                view.field.select_all();
                view.field.insert(&format!("{prefix}{body}"));
                view.active_cite_note = None;
                self.reset_blink();
            }
            Action::Draft(text) => {
                view.field.select_all();
                view.field.insert(&text);
                view.active_cite_note = None;
                self.reset_blink();
            }
            Action::Rewind => self.open_chat_rewind(address, None),
            Action::Menu(kind) => self.toggle_chat_picker(address, kind),
        }
        self.request_redraw();
    }

    pub(super) fn open_agent_command(&mut self, address: &str, cmd: &str) -> bool {
        if cmd == "/permissions" && self.chat_agent(address) == Some(ChatAgent::Codex) {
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
            _ => return false,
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
        view.catalog.agent = target.map(|t| t.agent);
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
        assert_eq!(view.model_rows(ChatAgent::Codex, Kind::Effort).len(), 2);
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

#[cfg(test)]
mod opencode_tests {
    use super::*;

    #[test]
    fn first_opencode_session_discards_unbound_catalog_once() {
        let mut view = ChatView::default();
        let (tx, rx) = mpsc::channel();
        view.catalog.pending = Some(rx);
        view.catalog.loaded_at = Some(std::time::Instant::now());
        view.bind_chat_session_id(ChatAgent::OpenCode, Some("ses_1".into()));
        assert!(view.catalog.pending.is_none() && view.catalog.loaded_at.is_none());
        assert!(tx.send(Default::default()).is_err());
        view.catalog.selected = Some(Selection {
            model: "p/m".into(),
            variant: None,
        });
        view.bind_chat_session_id(ChatAgent::OpenCode, Some("ses_1".into()));
        assert_eq!(view.selected_model(), Some("p/m"));
    }

    #[test]
    fn choices_are_session_bound_and_use_only_the_models_variants() {
        let agent = ChatAgent::OpenCode;
        let mut v = ChatView::default();
        v.catalog.agent = Some(agent);
        assert!(!v.can_select_model(agent));
        assert!(v.model_rows(agent, Kind::Model).is_empty());
        v.catalog.models = ["a", "b", "c"]
            .into_iter()
            .map(|id| Model {
                id: format!("p/{id}"),
                label: id.into(),
                description: String::new(),
                efforts: if id == "c" {
                    vec![]
                } else {
                    vec!["low".into(), "turbo".into()]
                },
                default_effort: None,
            })
            .collect();
        v.catalog.selected = Some(Selection {
            model: "p/a".into(),
            variant: Some("turbo".into()),
        });
        assert!(v.can_select_model(agent));
        let rows = v.model_rows(agent, Kind::Model);
        assert!(rows[0].checked);
        assert!(
            matches!(&rows[1].action,Action::OpenCode(s) if s.variant.as_deref()==Some("turbo"))
        );
        assert!(matches!(&rows[2].action,Action::OpenCode(s) if s.variant.is_none()));
        let levels = v.model_rows(agent, Kind::Effort);
        assert_eq!(levels.len(), 3);
        assert!(levels[2].checked);
        assert!(matches!(&levels[0].action,Action::OpenCode(s) if s.variant.is_none()));
        let (tx, rx) = mpsc::channel();
        v.catalog.switching = Some(rx);
        assert!(!v.can_select_model(agent));
        tx.send(None).unwrap();
        assert!(v.receive_catalog());
        assert!(v.note.is_some());
        assert_eq!(v.selected_model(), Some("p/a"));
    }
}
