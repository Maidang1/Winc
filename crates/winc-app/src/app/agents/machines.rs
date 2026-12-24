//! `hc` 远端机器（HC SSH）选择面板、添加/重命名/运行对话框与生命周期操作。
//!
//! 完全独立于 Winc 原有的 `app::remote` / `winc-backend::remote` 子系统，所有数据来自共享
//! [`super::Hub`] 的 `hc machine.*` RPC 与 `events.subscribe` 推送。

use winc_agent::{Machine, MachineAddParams, MachineState, RpcRequest, RpcResponse, State};
use winc_i18n::t;
use winit::keyboard::{Key, NamedKey};

use crate::app::git::form::{FormKind, FormPlan};
use crate::app::workspace::picker::PickerMode;
use crate::app::{AlertButton, App, NoticeKind, TextField, UserEvent};
use winc_layout::DialogPart;

/// HC 远端机器管理面板的状态。
pub(crate) struct HcMachineList {
    /// 当前面板层级：机器列表、某台机器的详情或远端目录浏览。
    pub(crate) stage: HcMachineStage,
    /// 若从「在远端主机新建持久终端」打开，选中已连接机器时直接开新 shell。
    pub(crate) for_terminal: bool,
    /// 若从「从 HC 远程主机添加文件夹」打开，选中机器后直接进入目录浏览。
    pub(crate) pick_folder: bool,
    /// 当前筛选后的显示行。
    pub(crate) rows: Vec<HcMachineRow>,
}

/// 远端目录浏览状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RemoteDirListing {
    /// 正在通过 `machine.exec` 读取远端目录。
    Loading,
    /// 已读到的子目录名列表（不含路径前缀，已排序去重）。
    Ready(Vec<String>),
    /// 读取失败原因。
    Error(String),
}

/// HC 远端机器面板所处的层级。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HcMachineStage {
    /// 列出所有已添加的远端机器。
    Machines,
    /// 查看并管理某台指定远端机器及其实例上的终端。
    Machine(String),
    /// 浏览指定远端机器上的 POSIX 目录以添加到左侧工作区栏。
    BrowseFolder {
        machine: String,
        dir: String,
        home: String,
        listing: RemoteDirListing,
    },
}

/// 面板右侧状态徽章的语义色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HcMachineTone {
    Ok,
    Accent,
    Warn,
    Err,
    Muted,
}

/// HC 远端机器面板的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HcMachineRow {
    pub(crate) kind: HcMachineRowKind,
    pub(crate) label: String,
    pub(crate) detail: String,
    pub(crate) status: Option<(String, HcMachineTone)>,
}

/// 面板每一行对应的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum HcMachineRowKind {
    /// 进入指定远端机器详情（或在 `for_terminal` 模式下直接新建持久 shell）。
    Machine(String),
    /// 打开「添加 HC 远端主机」对话框（可选预填目标）。
    AddMachine(Option<String>),
    /// 立即刷新远端机器列表。
    RefreshMachines,
    /// 打开/切到该远端终端或 agent（`hc attach machine/tN`）。
    Terminal(String),
    /// 在该机器上新建持久 shell。
    NewShell(String),
    /// 在该机器上启动指定 agent 命令。
    LaunchAgent { machine: String, command: String },
    /// 打开自定义命令/目录运行对话框。
    RunCustom(String),
    /// 立即重连（`machine.connect`）。
    Connect(String),
    /// 在终端中交互登录（`hc machine login`）。
    Login(String),
    /// 在终端中升级远端 `hc`（`hc machine update`）。
    UpdateHc(String),
    /// 打开重命名对话框（`machine.rename`）。
    Rename(String),
    /// 确认移除远端机器（`machine.rm`）。
    Remove(String),
    /// 打开该机器的远端目录浏览器以添加文件夹到工作区栏。
    BrowseFolders(String),
    /// 选择并添加远端目录到左侧工作区栏。
    SelectFolder { machine: String, path: String },
    /// 进入指定的远端目录继续浏览。
    EnterFolder { machine: String, path: String },
    /// 重试读取当前远端目录。
    RetryBrowse { machine: String, path: String },
    /// 返回机器列表。
    BackToMachines,
}

/// 在后台执行的机器管理 RPC 类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MachineOp {
    Connect,
    Rename { from: String },
    Remove,
}

/// 生成左侧栏和总览徽章用的 2 字符机器简称：IPv4 取最后一段，其余取前两个字母/数字大写。
pub(crate) fn machine_monogram(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        let last = parts[3];
        if last.len() <= 2 {
            return last.to_owned();
        }
        return last[last.len() - 2..].to_owned();
    }
    let chars: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if chars.is_empty() {
        "HC".to_owned()
    } else {
        chars
    }
}

/// 返回机器状态的本地化文字与色调。
pub(crate) fn machine_state_display(state: &MachineState) -> (String, HcMachineTone) {
    match state {
        MachineState::Connected => (t!("agents-machine-connected").to_owned(), HcMachineTone::Ok),
        MachineState::Connecting => (
            t!("agents-machine-connecting").to_owned(),
            HcMachineTone::Accent,
        ),
        MachineState::NeedsLogin => (
            t!("agents-machine-needs-login").to_owned(),
            HcMachineTone::Warn,
        ),
        MachineState::Unreachable => (
            t!("agents-machine-unreachable").to_owned(),
            HcMachineTone::Err,
        ),
        MachineState::Unknown(other) => (other.clone(), HcMachineTone::Muted),
    }
}

fn state_sort_rank(state: &MachineState) -> u8 {
    match state {
        MachineState::Connected => 0,
        MachineState::Connecting => 1,
        MachineState::NeedsLogin => 2,
        MachineState::Unreachable => 3,
        MachineState::Unknown(_) => 4,
    }
}

fn invalid_machine_name(name: &str) -> bool {
    name.contains(char::is_whitespace) || name.contains('/')
}

fn state_label(state: State) -> &'static str {
    match state {
        State::Working => t!("agents-state-working"),
        State::Blocked(_) => t!("agents-state-blocked"),
        State::Done => t!("agents-state-done"),
        State::Error => t!("agents-state-error"),
        State::Idle => t!("agents-state-idle"),
        State::Unreported => t!("agents-state-unreported"),
        State::Unknown => t!("agents-state-unknown"),
        State::Exited => t!("agents-state-exited"),
    }
}

impl App {
    /// 收集当前已知的全部 HC 远端机器（合并 `hub.machines()` 与只出现在终端地址中的机器名）。
    pub(crate) fn hc_all_machines(&self) -> Vec<(String, Option<Machine>)> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let mut out: Vec<(String, Option<Machine>)> = hub
            .machines()
            .iter()
            .map(|m| (m.name.clone(), Some(m.clone())))
            .collect();
        for term in hub.registry().iter() {
            if !winc_agent::tree::is_candidate(term, hub.registry().terminals()) {
                continue;
            }
            if let Some(m) = term.machine()
                && !out.iter().any(|(n, _)| n == m)
            {
                out.push((m.to_owned(), None));
            }
        }
        out.sort_by(|a, b| {
            let ra = a.1.as_ref().map_or(4, |m| state_sort_rank(&m.state));
            let rb = b.1.as_ref().map_or(4, |m| state_sort_rank(&m.state));
            ra.cmp(&rb).then_with(|| a.0.cmp(&b.0))
        });
        out
    }

    /// 打开 HC 远端机器列表面板。
    pub(in crate::app) fn open_hc_machines_picker(&mut self) {
        self.open_hc_picker_with(HcMachineStage::Machines, false, false);
    }

    /// 打开某台 HC 远端机器的详情面板。
    pub(in crate::app) fn open_hc_machine_detail_picker(&mut self, machine: String) {
        self.open_hc_picker_with(HcMachineStage::Machine(machine), false, false);
    }

    /// 打开「在 HC 远端主机新建持久终端」选择面板。
    pub(in crate::app) fn open_hc_machine_terminal_picker(&mut self) {
        self.open_hc_picker_with(HcMachineStage::Machines, true, false);
    }

    /// 打开「从 HC 远程主机添加文件夹」主机选择面板。
    pub(in crate::app) fn open_hc_folder_picker(&mut self) {
        self.open_hc_picker_with(HcMachineStage::Machines, false, true);
    }

    /// 直接打开某台 HC 远端机器的目录浏览器。
    pub(in crate::app) fn open_hc_machine_folder_browser(&mut self, machine: String) {
        self.open_hc_picker_with(
            HcMachineStage::BrowseFolder {
                machine: machine.clone(),
                dir: String::new(),
                home: String::new(),
                listing: RemoteDirListing::Loading,
            },
            false,
            true,
        );
        self.request_hc_dir_listing(&machine, "");
    }

    fn open_hc_picker_with(&mut self, stage: HcMachineStage, for_terminal: bool, pick_folder: bool) {
        if !self.agents_enabled() {
            return;
        }
        self.ensure_agents_connected();
        self.agents_hub().borrow_mut().refresh_machines();
        if self.overlays.picker.open {
            self.close_picker();
        }
        self.finish_name_input();
        let picker = &mut self.overlays.picker;
        picker.mode = PickerMode::HcMachines(HcMachineList {
            stage,
            for_terminal,
            pick_folder,
            rows: Vec::new(),
        });
        picker.log_choices = None;
        picker.tab_windows = None;
        picker.open = true;
        picker.doc = self.editor.active().map(|d| d.id);
        picker.input.set_text("");
        picker.selected = 0;
        picker.scroll = 0.0;
        self.set_focus(crate::app::Focus::Picker);
        self.hc_machines_picker_refresh();
        self.relayout();
        self.reset_blink();
        self.request_redraw();
    }

    /// 返回当前 HC 远端机器面板右端显示的提示文字。
    pub(crate) fn hc_machines_picker_hint(&self) -> String {
        let Some(list) = self.overlays.picker.hc_machines() else {
            return String::new();
        };
        match &list.stage {
            HcMachineStage::Machines => {
                let count = self.agents_hub().borrow().machines().len();
                t!("agents-hc-picker-count", count = count)
            }
            HcMachineStage::Machine(name) => name.clone(),
            HcMachineStage::BrowseFolder { machine, .. } => machine.clone(),
        }
    }

    /// 处理 HC 远端机器面板中的特殊按键：
    /// - 浏览目录时：`⇥` 进入选中的子目录，输入为空时 `⌫` 返回上一级（已在 `/` 时退回主机列表）。
    /// - 机器详情时：输入为空时 `⌫` 返回主机列表。
    pub(in crate::app) fn hc_machines_picker_key(&mut self, key: &Key) -> bool {
        let browsing = self
            .overlays
            .picker
            .hc_machines()
            .is_some_and(|l| matches!(l.stage, HcMachineStage::BrowseFolder { .. }));
        if browsing && matches!(key, Key::Named(NamedKey::Tab)) {
            let enter = self
                .overlays
                .picker
                .hits
                .get(self.overlays.picker.selected)
                .and_then(|&i| self.overlays.picker.hc_machines()?.rows.get(i))
                .and_then(|r| match &r.kind {
                    HcMachineRowKind::EnterFolder { machine, path } => {
                        Some((machine.clone(), path.clone()))
                    }
                    _ => None,
                });
            if let Some((machine, path)) = enter {
                self.enter_hc_remote_dir(&machine, &path);
                return true;
            }
            return false;
        }
        if !matches!(key, Key::Named(NamedKey::Backspace)) {
            return false;
        }
        if !self.overlays.picker.input.text().is_empty() {
            return false;
        }
        if let Some(HcMachineStage::BrowseFolder { machine, dir, .. }) = self
            .overlays
            .picker
            .hc_machines()
            .map(|l| l.stage.clone())
        {
            if !dir.is_empty() && dir != "/" {
                let parent = parent_posix(&dir);
                self.enter_hc_remote_dir(&machine, &parent);
                return true;
            }
        }
        self.hc_machines_picker_back()
    }

    /// 从详情或目录浏览返回机器列表；已在顶层时返回 `false` 交由外层关闭面板。
    pub(in crate::app) fn hc_machines_picker_back(&mut self) -> bool {
        let in_sub = self.overlays.picker.hc_machines().is_some_and(|l| {
            matches!(
                l.stage,
                HcMachineStage::Machine(_) | HcMachineStage::BrowseFolder { .. }
            )
        });
        if !in_sub {
            return false;
        }
        self.agents.pending_dir_browse = None;
        if let Some(list) = self.overlays.picker.hc_machines_mut() {
            let keep_pick_folder = matches!(list.stage, HcMachineStage::BrowseFolder { .. })
                && list.pick_folder;
            list.stage = HcMachineStage::Machines;
            list.for_terminal = false;
            list.pick_folder = keep_pick_folder;
        }
        self.overlays.picker.input.set_text("");
        self.overlays.picker.selected = 0;
        self.overlays.picker.scroll = 0.0;
        self.hc_machines_picker_refresh();
        self.request_redraw();
        true
    }

    /// 刷新 HC 远端机器面板的行列表。
    pub(crate) fn hc_machines_picker_refresh(&mut self) {
        let Some((stage, for_terminal, pick_folder)) = self
            .overlays
            .picker
            .hc_machines()
            .map(|l| (l.stage.clone(), l.for_terminal, l.pick_folder))
        else {
            return;
        };
        let query_raw = self.overlays.picker.input.text().trim().to_owned();
        let query = query_raw.to_ascii_lowercase();
        let rows = match stage {
            HcMachineStage::Machines => {
                self.build_hc_machine_list_rows(&query_raw, &query, for_terminal || pick_folder)
            }
            HcMachineStage::Machine(name) => self.build_hc_machine_detail_rows(&name, &query),
            HcMachineStage::BrowseFolder {
                machine,
                dir,
                home,
                listing,
            } => build_hc_folder_browse_rows(&machine, &dir, &home, &listing, &query_raw, &query),
        };
        let hit_count = rows.len();
        if let Some(list) = self.overlays.picker.hc_machines_mut() {
            list.rows = rows;
        }
        self.overlays.picker.hits = (0..hit_count).collect();
        if self.overlays.picker.selected >= hit_count {
            self.overlays.picker.selected = hit_count.saturating_sub(1);
        }
    }

    fn build_hc_machine_list_rows(
        &self,
        query_raw: &str,
        query: &str,
        for_terminal: bool,
    ) -> Vec<HcMachineRow> {
        let machines = self.hc_all_machines();
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();

        let mut rows = Vec::new();
        let mut exact_match = false;
        for (name, meta) in &machines {
            if name.eq_ignore_ascii_case(query_raw) {
                exact_match = true;
            }
            let target = meta.as_ref().map(|m| m.target.as_str()).unwrap_or("");
            let host = meta.as_ref().map(|m| m.host.as_str()).unwrap_or("");
            if !query.is_empty()
                && !name.to_ascii_lowercase().contains(query)
                && !target.to_ascii_lowercase().contains(query)
                && !host.to_ascii_lowercase().contains(query)
            {
                continue;
            }
            let live_count = reg
                .iter()
                .filter(|t| t.live && t.machine() == Some(name.as_str()))
                .count();
            let waiting = reg
                .iter()
                .filter(|t| {
                    t.machine() == Some(name.as_str())
                        && winc_agent::tree::is_candidate(t, reg.terminals())
                        && t.state().needs_attention()
                })
                .count();
            let mut detail_parts = Vec::new();
            if let Some(m) = meta {
                if !m.host.is_empty() && m.host != *name {
                    detail_parts.push(m.host.clone());
                } else if !m.target.is_empty() && !m.via {
                    detail_parts.push(m.target.clone());
                }
                if m.via {
                    detail_parts.push("via".to_owned());
                }
            }
            if live_count > 0 {
                detail_parts.push(t!("agents-hc-term-count", count = live_count));
            }
            if waiting > 0 {
                detail_parts.push(t!("agents-status-waiting", count = waiting));
            }
            let status = meta.as_ref().map(|m| machine_state_display(&m.state));
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::Machine(name.clone()),
                label: name.clone(),
                detail: detail_parts.join(" · "),
                status,
            });
        }

        if !for_terminal && !query_raw.is_empty() && !exact_match {
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::AddMachine(Some(query_raw.to_owned())),
                label: t!("agents-hc-add-target", target = query_raw),
                detail: String::new(),
                status: None,
            });
        }
        rows.push(HcMachineRow {
            kind: HcMachineRowKind::AddMachine(None),
            label: t!("agents-hc-add-row").to_owned(),
            detail: t!("agents-hc-add-row-detail").to_owned(),
            status: None,
        });
        rows.push(HcMachineRow {
            kind: HcMachineRowKind::RefreshMachines,
            label: t!("agents-hc-refresh").to_owned(),
            detail: String::new(),
            status: None,
        });
        rows
    }

    fn build_hc_machine_detail_rows(&self, machine: &str, query: &str) -> Vec<HcMachineRow> {
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let meta = hub.machine(machine);
        let needs_attention = meta.is_some_and(|m| {
            matches!(m.state, MachineState::NeedsLogin | MachineState::Unreachable)
        });

        let mut rows = Vec::new();
        let matches_query = |label: &str, detail: &str| {
            query.is_empty()
                || label.to_ascii_lowercase().contains(query)
                || detail.to_ascii_lowercase().contains(query)
        };

        // 需要登录或不可达时，把登录与重连排到最前。
        if needs_attention {
            let login = t!("agents-hc-login");
            if matches_query(login, machine) {
                rows.push(HcMachineRow {
                    kind: HcMachineRowKind::Login(machine.to_owned()),
                    label: login.to_owned(),
                    detail: format!("hc machine login {machine}"),
                    status: meta.map(|m| machine_state_display(&m.state)),
                });
            }
            let conn = t!("agents-hc-connect");
            if matches_query(conn, machine) {
                rows.push(HcMachineRow {
                    kind: HcMachineRowKind::Connect(machine.to_owned()),
                    label: conn.to_owned(),
                    detail: meta
                        .and_then(|m| m.why.clone())
                        .unwrap_or_default(),
                    status: None,
                });
            }
        }

        // 列出该机器上的所有存活终端（含持久 shell）及已结束的 agent（存活且需关注/运行中优先，已结束靠后）。
        let mut terms: Vec<&winc_agent::Terminal> = reg
            .iter()
            .filter(|t| {
                t.machine() == Some(machine)
                    && (t.live || winc_agent::tree::is_candidate(t, reg.terminals()))
            })
            .collect();
        terms.sort_by_key(|t| {
            let rank = if !t.live {
                4
            } else if t.state().needs_attention() {
                0
            } else if t.state() == State::Working {
                1
            } else {
                2
            };
            (rank, std::cmp::Reverse(t.status_ms.unwrap_or(t.created_ms)), t.address.as_str())
        });
        for term in terms {
            let label = winc_agent::describe::name(term);
            let task = winc_agent::describe::task(term);
            let detail = format!("{} · {task}", term.address);
            if !matches_query(&label, &detail) {
                continue;
            }
            let st = term.state();
            let tone = match st {
                State::Done => HcMachineTone::Ok,
                State::Working => HcMachineTone::Accent,
                State::Blocked(_) => HcMachineTone::Warn,
                State::Error => HcMachineTone::Err,
                _ => HcMachineTone::Muted,
            };
            let word = state_label(st).to_owned();
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::Terminal(term.address.clone()),
                label,
                detail,
                status: Some((word, tone)),
            });
        }

        // 新建终端、添加文件夹与启动远端 agent。
        let actions: Vec<(HcMachineRowKind, String, String)> = vec![
            (
                HcMachineRowKind::BrowseFolders(machine.to_owned()),
                t!("agents-hc-add-folder").to_owned(),
                t!("agents-hc-add-folder-detail", machine = machine),
            ),
            (
                HcMachineRowKind::NewShell(machine.to_owned()),
                t!("agents-hc-new-shell").to_owned(),
                t!("agents-hc-new-shell-detail", machine = machine),
            ),
            (
                HcMachineRowKind::LaunchAgent {
                    machine: machine.to_owned(),
                    command: "claude".to_owned(),
                },
                t!("agents-launch-kind", name = "claude-code"),
                machine.to_owned(),
            ),
            (
                HcMachineRowKind::LaunchAgent {
                    machine: machine.to_owned(),
                    command: "codex".to_owned(),
                },
                t!("agents-launch-kind", name = "codex"),
                machine.to_owned(),
            ),
            (
                HcMachineRowKind::RunCustom(machine.to_owned()),
                t!("agents-hc-run-custom").to_owned(),
                t!("agents-hc-run-custom-detail").to_owned(),
            ),
        ];
        for (kind, label, detail) in actions {
            if matches_query(&label, &detail) {
                rows.push(HcMachineRow {
                    kind,
                    label,
                    detail,
                    status: None,
                });
            }
        }

        // 机器管理操作。
        let mut mgmt: Vec<(HcMachineRowKind, String, String)> = Vec::new();
        if !needs_attention {
            mgmt.push((
                HcMachineRowKind::Connect(machine.to_owned()),
                t!("agents-hc-connect").to_owned(),
                String::new(),
            ));
            mgmt.push((
                HcMachineRowKind::Login(machine.to_owned()),
                t!("agents-hc-login").to_owned(),
                format!("hc machine login {machine}"),
            ));
        }
        mgmt.push((
            HcMachineRowKind::UpdateHc(machine.to_owned()),
            t!("agents-hc-update").to_owned(),
            format!("hc machine update {machine}"),
        ));
        mgmt.push((
            HcMachineRowKind::Rename(machine.to_owned()),
            t!("agents-hc-rename").to_owned(),
            machine.to_owned(),
        ));
        mgmt.push((
            HcMachineRowKind::Remove(machine.to_owned()),
            t!("agents-hc-remove").to_owned(),
            t!("agents-hc-remove-detail").to_owned(),
        ));
        mgmt.push((
            HcMachineRowKind::BackToMachines,
            t!("agents-hc-back").to_owned(),
            String::new(),
        ));
        for (kind, label, detail) in mgmt {
            if matches_query(&label, &detail) {
                rows.push(HcMachineRow {
                    kind,
                    label,
                    detail,
                    status: None,
                });
            }
        }

        rows
    }

    /// 确认 HC 远端机器面板当前选中行。
    pub(in crate::app) fn hc_machines_picker_accept(&mut self) {
        let row = self
            .overlays
            .picker
            .hits
            .get(self.overlays.picker.selected)
            .and_then(|&i| self.overlays.picker.hc_machines()?.rows.get(i))
            .map(|r| r.kind.clone());
        let (for_terminal, pick_folder) = self
            .overlays
            .picker
            .hc_machines()
            .map_or((false, false), |l| (l.for_terminal, l.pick_folder));
        let Some(kind) = row else {
            return;
        };
        match kind {
            HcMachineRowKind::Machine(name) => {
                if pick_folder {
                    self.enter_hc_remote_dir(&name, "");
                    return;
                }
                let connected = self
                    .agents_hub()
                    .borrow()
                    .machine(&name)
                    .is_some_and(|m| m.state.is_connected());
                if for_terminal && connected {
                    self.close_picker();
                    self.launch_on_hc_machine(&name, "", None);
                    return;
                }
                if let Some(list) = self.overlays.picker.hc_machines_mut() {
                    list.stage = HcMachineStage::Machine(name);
                    list.for_terminal = false;
                }
                self.overlays.picker.input.set_text("");
                self.overlays.picker.selected = 0;
                self.overlays.picker.scroll = 0.0;
                self.hc_machines_picker_refresh();
                self.request_redraw();
            }
            HcMachineRowKind::BrowseFolders(machine) => {
                self.enter_hc_remote_dir(&machine, "");
            }
            HcMachineRowKind::SelectFolder { machine, path } => {
                self.close_picker();
                self.activate_hc_workspace(winc_config::HcWorkspace { machine, path });
            }
            HcMachineRowKind::EnterFolder { machine, path }
            | HcMachineRowKind::RetryBrowse { machine, path } => {
                self.enter_hc_remote_dir(&machine, &path);
            }
            HcMachineRowKind::AddMachine(prefill) => {
                self.close_picker();
                self.open_hc_machine_add_dialog(prefill);
            }
            HcMachineRowKind::RefreshMachines => {
                self.agents_hub().borrow_mut().refresh_machines();
                self.request_redraw();
            }
            HcMachineRowKind::Terminal(addr) => {
                self.close_picker();
                self.open_agent(&addr);
            }
            HcMachineRowKind::NewShell(machine) => {
                self.close_picker();
                self.launch_on_hc_machine(&machine, "", None);
            }
            HcMachineRowKind::LaunchAgent { machine, command } => {
                self.close_picker();
                self.launch_on_hc_machine(&machine, &command, None);
            }
            HcMachineRowKind::RunCustom(machine) => {
                self.close_picker();
                self.open_hc_machine_run_dialog(machine);
            }
            HcMachineRowKind::Connect(machine) => {
                self.connect_hc_machine(&machine);
            }
            HcMachineRowKind::Login(machine) => {
                self.close_picker();
                self.login_hc_machine(&machine);
            }
            HcMachineRowKind::UpdateHc(machine) => {
                self.close_picker();
                self.update_hc_machine(&machine);
            }
            HcMachineRowKind::Rename(machine) => {
                self.close_picker();
                self.open_hc_machine_rename_dialog(machine);
            }
            HcMachineRowKind::Remove(machine) => {
                self.close_picker();
                self.ask_remove_hc_machine(&machine);
            }
            HcMachineRowKind::BackToMachines => {
                self.hc_machines_picker_back();
            }
        }
    }

    // ─── 对话框 ─────────────────────────────────────────────────────────────

    /// 打开「添加 HC 远端主机」对话框。
    pub(in crate::app) fn open_hc_machine_add_dialog(&mut self, prefill: Option<String>) {
        if !self.agents_enabled() {
            return;
        }
        self.ensure_agents_connected();
        if self.overlays.form_dialog.is_some() {
            return;
        }
        let mut field = TextField::default();
        if let Some(target) = prefill {
            field.set_text(&target);
        }
        self.show_form_dialog(FormKind::HcMachineAdd, field, DialogPart::Branch);
        if let Some(dialog) = &mut self.overlays.form_dialog {
            dialog.second = TextField::default();
            dialog.third = TextField::default();
            dialog.checkout = false;
        }
    }

    /// 打开「重命名 HC 远端主机」对话框。
    pub(in crate::app) fn open_hc_machine_rename_dialog(&mut self, machine: String) {
        if self.overlays.form_dialog.is_some() {
            return;
        }
        let mut field = TextField::default();
        field.set_text(&machine);
        self.show_form_dialog(
            FormKind::HcMachineRename(machine),
            field,
            DialogPart::Branch,
        );
    }

    /// 打开「在 HC 远端主机运行」对话框（命令与目录均可选）。
    pub(in crate::app) fn open_hc_machine_run_dialog(&mut self, machine: String) {
        if self.overlays.form_dialog.is_some() {
            return;
        }
        self.show_form_dialog(
            FormKind::HcMachineRun(machine),
            TextField::default(),
            DialogPart::Branch,
        );
        if let Some(dialog) = &mut self.overlays.form_dialog {
            dialog.second = TextField::default();
        }
    }

    /// 校验「添加 HC 远端主机」表单。
    pub(crate) fn hc_machine_add_plan(
        &self,
        target: &str,
        name: &str,
        via: &str,
    ) -> FormPlan {
        let target = target.trim();
        let name = name.trim();
        let via = via.trim();
        let (problem, problem_in) = if !target.is_empty() && !via.is_empty() {
            (
                Some(t!("agents-hc-add-target-via-conflict").to_owned()),
                Some(DialogPart::Third),
            )
        } else if target.is_empty() && via.is_empty() {
            (None, None)
        } else if !via.is_empty() && name.is_empty() {
            (
                Some(t!("agents-hc-add-via-needs-name").to_owned()),
                Some(DialogPart::Second),
            )
        } else if !name.is_empty() && invalid_machine_name(name) {
            (
                Some(t!("agents-hc-name-invalid").to_owned()),
                Some(DialogPart::Second),
            )
        } else if !name.is_empty() && self.agents_hub().borrow().machine(name).is_some() {
            (
                Some(t!("agents-hc-name-taken").to_owned()),
                Some(DialogPart::Second),
            )
        } else {
            (None, None)
        };
        let has_source = !target.is_empty() || !via.is_empty();
        FormPlan {
            problem: problem.clone(),
            problem_in,
            confirm: t!("agents-hc-add-button"),
            enabled: has_source && problem.is_none(),
            base: String::new(),
            base_enabled: false,
            dir: None,
        }
    }

    /// 提交「添加 HC 远端主机」表单。
    pub(in crate::app) fn submit_hc_machine_add(&mut self) {
        let Some(dialog) = &self.overlays.form_dialog else {
            return;
        };
        let target = dialog.name.text().trim().to_owned();
        let name = dialog.second.text().trim().to_owned();
        let via = dialog.third.text().trim().to_owned();
        let interactive = dialog.checkout;
        if !self.hc_machine_add_plan(&target, &name, &via).enabled {
            return;
        }
        if interactive {
            let mut args = vec!["machine".to_owned(), "add".to_owned(), "--install".to_owned()];
            if !via.is_empty() {
                args.push("--via".to_owned());
                args.push(via);
                args.push("--name".to_owned());
                args.push(name.clone());
            } else {
                args.push(target.clone());
                if !name.is_empty() {
                    args.push("--name".to_owned());
                    args.push(name.clone());
                }
            }
            let title_name = if !name.is_empty() { name } else { target };
            self.close_form_dialog();
            self.new_editor_hc_command_terminal(format!("hc add {title_name}"), args);
            return;
        }
        let params = MachineAddParams {
            target: (!target.is_empty()).then_some(target),
            name: (!name.is_empty()).then_some(name),
            via: (!via.is_empty()).then_some(via),
            session: None,
            temporary: false,
        };
        let req_id = self
            .agents_hub()
            .borrow_mut()
            .request(self.link.key, RpcRequest::MachineAdd(params.clone()));
        if let Some(id) = req_id {
            self.agents.pending_machine_add = Some((id, params));
            if let Some(dialog) = &mut self.overlays.form_dialog {
                dialog.running = Some(id);
                dialog.error = None;
            }
        } else if let Some(dialog) = &mut self.overlays.form_dialog {
            dialog.error = Some(t!("agents-missing-title").to_owned());
        }
        self.request_redraw();
    }

    /// 校验「重命名 HC 远端主机」表单。
    pub(crate) fn hc_machine_rename_plan(&self, current: &str, next: &str) -> FormPlan {
        let next = next.trim();
        let problem = if next.is_empty() || next == current {
            None
        } else if invalid_machine_name(next) {
            Some(t!("agents-hc-name-invalid").to_owned())
        } else if self.agents_hub().borrow().machine(next).is_some() {
            Some(t!("agents-hc-name-taken").to_owned())
        } else {
            None
        };
        FormPlan {
            enabled: !next.is_empty() && next != current && problem.is_none(),
            problem,
            problem_in: None,
            confirm: t!("agents-hc-rename-button"),
            base: String::new(),
            base_enabled: false,
            dir: None,
        }
    }

    /// 提交「重命名 HC 远端主机」表单。
    pub(in crate::app) fn submit_hc_machine_rename(&mut self, current: String) {
        let Some(dialog) = &self.overlays.form_dialog else {
            return;
        };
        let next = dialog.name.text().trim().to_owned();
        if !self.hc_machine_rename_plan(&current, &next).enabled {
            return;
        }
        let req_id = self.agents_hub().borrow_mut().request(
            self.link.key,
            RpcRequest::MachineRename {
                machine: current.clone(),
                new_name: next.clone(),
            },
        );
        if let Some(id) = req_id {
            self.agents
                .pending_machine_actions
                .insert(id, (MachineOp::Rename { from: current }, next));
            if let Some(dialog) = &mut self.overlays.form_dialog {
                dialog.running = Some(id);
                dialog.error = None;
            }
        }
        self.request_redraw();
    }

    /// 校验「在 HC 远端主机运行」表单（命令和目录均留空表示默认 shell + 主目录）。
    pub(crate) fn hc_machine_run_plan(&self) -> FormPlan {
        FormPlan {
            problem: None,
            problem_in: None,
            confirm: t!("agents-hc-run-button"),
            enabled: true,
            base: String::new(),
            base_enabled: false,
            dir: None,
        }
    }

    /// 提交「在 HC 远端主机运行」表单。
    pub(in crate::app) fn submit_hc_machine_run(&mut self, machine: String) {
        let Some(dialog) = &self.overlays.form_dialog else {
            return;
        };
        let cmd = dialog.name.text().trim().to_owned();
        let cwd = {
            let trimmed = dialog.second.text().trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        };
        self.close_form_dialog();
        self.launch_on_hc_machine(&machine, &cmd, cwd);
    }

    // ─── 远端机器操作 ────────────────────────────────────────────────────────

    /// 发送 `machine.connect` 立即重连指定远端机器。
    pub(in crate::app) fn connect_hc_machine(&mut self, machine: &str) {
        self.ensure_agents_connected();
        if let Some(id) = self.agents_hub().borrow_mut().request(
            self.link.key,
            RpcRequest::MachineConnect {
                machine: machine.to_owned(),
            },
        ) {
            self.agents
                .pending_machine_actions
                .insert(id, (MachineOp::Connect, machine.to_owned()));
        }
    }

    /// 在编辑区打开终端执行 `hc machine login <machine>`。
    pub(in crate::app) fn login_hc_machine(&mut self, machine: &str) {
        self.new_editor_hc_command_terminal(
            format!("hc login {machine}"),
            vec!["machine".to_owned(), "login".to_owned(), machine.to_owned()],
        );
    }

    /// 在编辑区打开终端执行 `hc machine update <machine>`。
    pub(in crate::app) fn update_hc_machine(&mut self, machine: &str) {
        self.new_editor_hc_command_terminal(
            format!("hc update {machine}"),
            vec![
                "machine".to_owned(),
                "update".to_owned(),
                machine.to_owned(),
            ],
        );
    }

    /// 弹出确认框，确认后移除远端机器（其上终端保持运行）。
    pub(in crate::app) fn ask_remove_hc_machine(&mut self, machine: &str) {
        let title = t!("agents-hc-remove-title", name = machine);
        let detail = t!("agents-hc-remove-desc");
        let buttons = vec![
            AlertButton::new(t!("agents-hc-remove-confirm")),
            AlertButton::cancel(t!("common-cancel")),
        ];
        self.agents.pending_machine_remove = Some(machine.to_owned());
        let done = |i, _| Some(UserEvent::HcMachineRemoveConfirmed(i == 0));
        if !self.show_alert(&title, detail, buttons, None, done) {
            self.agents.pending_machine_remove = None;
        }
    }

    /// 处理移除远端机器确认框结果。
    pub(in crate::app) fn remove_hc_machine_confirmed(&mut self, confirmed: bool) {
        let Some(machine) = self.agents.pending_machine_remove.take() else {
            return;
        };
        if !confirmed {
            return;
        }
        if let Some(id) = self.agents_hub().borrow_mut().request(
            self.link.key,
            RpcRequest::MachineRemove {
                machine: machine.clone(),
            },
        ) {
            self.agents
                .pending_machine_actions
                .insert(id, (MachineOp::Remove, machine));
        }
    }

    /// 切换到指定机器的远端目录并触发异步 `machine.exec` 读取。
    pub(crate) fn enter_hc_remote_dir(&mut self, machine: &str, dir: &str) {
        let prev_home = match self.overlays.picker.hc_machines().map(|l| &l.stage) {
            Some(HcMachineStage::BrowseFolder {
                machine: cur_m,
                home,
                ..
            }) if cur_m == machine => home.clone(),
            _ => String::new(),
        };
        if let Some(list) = self.overlays.picker.hc_machines_mut() {
            list.stage = HcMachineStage::BrowseFolder {
                machine: machine.to_owned(),
                dir: dir.to_owned(),
                home: prev_home,
                listing: RemoteDirListing::Loading,
            };
        }
        self.overlays.picker.input.set_text("");
        self.overlays.picker.selected = 0;
        self.overlays.picker.scroll = 0.0;
        self.hc_machines_picker_refresh();
        self.request_hc_dir_listing(machine, dir);
        self.request_redraw();
    }

    fn request_hc_dir_listing(&mut self, machine: &str, dir: &str) {
        let quoted = shell_single_quote(dir);
        let script = format!(
            "h=$(cd ~ 2>/dev/null && pwd -P || pwd); printf 'HOME:%s\\n' \"$h\"; \
             t={quoted}; \
             case \"$t\" in \"\"|\"~\") t=\"$h\" ;; \"~/\"*) t=\"$h/${{t#~/}}\" ;; esac; \
             if ! cd -- \"$t\" 2>/dev/null; then printf 'ERR:cannot access %s\\n' \"$t\"; exit 1; fi; \
             printf 'CUR:%s\\n' \"$(pwd -P)\"; \
             for e in * .[!.]* ..?*; do [ -d \"$e\" ] && printf 'DIR:%s\\n' \"$e\"; done"
        );
        let req = RpcRequest::MachineExec(winc_agent::ExecParams {
            on: Some(machine.to_owned()),
            argv: Vec::new(),
            line: Some(script),
            cwd: None,
            timeout: Some(10),
        });
        if let Some(id) = self.agents_hub().borrow_mut().request(self.link.key, req) {
            self.agents.pending_dir_browse = Some((id, machine.to_owned(), dir.to_owned()));
        } else if let Some(list) = self.overlays.picker.hc_machines_mut()
            && let HcMachineStage::BrowseFolder { listing, .. } = &mut list.stage
        {
            *listing = RemoteDirListing::Error(t!("agents-missing-title").to_owned());
        }
    }

    /// 处理远端机器 RPC 应答；若 `id` 属于机器操作则返回 `true`。
    pub(in crate::app) fn receive_machine_response(
        &mut self,
        id: winc_agent::RequestId,
        result: &Result<RpcResponse, String>,
    ) -> bool {
        if self
            .agents
            .pending_dir_browse
            .as_ref()
            .is_some_and(|(req_id, _, _)| *req_id == id)
        {
            let (_, machine, req_dir) = self.agents.pending_dir_browse.take().unwrap();
            let parsed = match result {
                Ok(RpcResponse::Exec(out)) => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if out.timed_out {
                        Err(t!("agents-hc-browse-timeout").to_owned())
                    } else if out.code == Some(0) {
                        parse_remote_dir_output(&stdout)
                    } else {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                        match parse_remote_dir_output(&stdout) {
                            Err(msg) if !msg.is_empty() => Err(msg),
                            _ if !stderr.is_empty() => Err(stderr),
                            _ => Err(t!("agents-hc-browse-failed", error = "exit").to_owned()),
                        }
                    }
                }
                Ok(_) => Err("unexpected response".to_owned()),
                Err(err) => Err(err.clone()),
            };
            if let Some(list) = self.overlays.picker.hc_machines_mut()
                && let HcMachineStage::BrowseFolder {
                    machine: cur_m,
                    dir,
                    home,
                    listing,
                } = &mut list.stage
                && *cur_m == machine
            {
                match parsed {
                    Ok((new_home, cur_dir, dirs)) => {
                        if !new_home.is_empty() {
                            *home = new_home;
                        }
                        *dir = cur_dir;
                        *listing = RemoteDirListing::Ready(dirs);
                    }
                    Err(err) => {
                        if dir.is_empty() {
                            *dir = req_dir;
                        }
                        *listing = RemoteDirListing::Error(err);
                    }
                }
            }
            if self.overlays.picker.open && self.overlays.picker.hc_machines().is_some() {
                self.hc_machines_picker_refresh();
            }
            self.request_redraw();
            return true;
        }

        if self
            .agents
            .pending_machine_add
            .as_ref()
            .is_some_and(|(req_id, _)| *req_id == id)
        {
            self.agents.pending_machine_add = None;
            match result {
                Ok(RpcResponse::Machine(m)) => {
                    if self
                        .overlays
                        .form_dialog
                        .as_ref()
                        .is_some_and(|d| matches!(d.kind, FormKind::HcMachineAdd))
                    {
                        self.close_form_dialog();
                    }
                    self.agents_hub().borrow_mut().refresh_machines();
                    self.notify(
                        NoticeKind::Info,
                        t!("agents-hc-add-ok", name = m.name.as_str()),
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    let suggest_interactive =
                        err.starts_with("hc_missing:") || err.starts_with("unreachable:");
                    if let Some(dialog) = self
                        .overlays
                        .form_dialog
                        .as_mut()
                        .filter(|d| matches!(d.kind, FormKind::HcMachineAdd))
                    {
                        dialog.running = None;
                        if suggest_interactive {
                            dialog.checkout = true;
                            dialog.error = Some(t!(
                                "agents-hc-add-interactive-hint",
                                error = err.as_str()
                            ));
                        } else {
                            dialog.error = Some(err.clone());
                        }
                    } else {
                        self.notify(NoticeKind::Error, err.clone());
                    }
                }
            }
            self.request_redraw();
            return true;
        }

        if let Some((op, name)) = self.agents.pending_machine_actions.remove(&id) {
            match (op, result) {
                (MachineOp::Connect, Ok(RpcResponse::Machine(m))) => {
                    self.agents_hub().borrow_mut().refresh_machines();
                    if m.state == MachineState::NeedsLogin {
                        self.notify(
                            NoticeKind::Warning,
                            t!("agents-hc-needs-login-hint", name = m.name.as_str()),
                        );
                    } else if m.state.is_connected() {
                        self.notify(
                            NoticeKind::Info,
                            t!("agents-hc-connected-ok", name = m.name.as_str()),
                        );
                    }
                }
                (MachineOp::Rename { from }, Ok(RpcResponse::Machine(m))) => {
                    if self
                        .overlays
                        .form_dialog
                        .as_ref()
                        .is_some_and(|d| matches!(d.kind, FormKind::HcMachineRename(_)))
                    {
                        self.close_form_dialog();
                    }
                    let new_name = m.name.clone();
                    if let Some(active) = self.agents.active_remote.as_mut()
                        && active.machine == from
                    {
                        active.machine = new_name.clone();
                    }
                    if let crate::app::agents::AgentScope::RemoteWorkspace(ws) =
                        &mut self.agents.scope
                        && ws.machine == from
                    {
                        ws.machine = new_name.clone();
                    } else if let crate::app::agents::AgentScope::Machine(m) =
                        &mut self.agents.scope
                        && *m == from
                    {
                        *m = new_name.clone();
                    }
                    if let Some(crate::app::agents::AgentScope::RemoteWorkspace(ws)) =
                        self.agents.slot_scope.as_mut()
                        && ws.machine == from
                    {
                        ws.machine = new_name.clone();
                    } else if let Some(crate::app::agents::AgentScope::Machine(m)) =
                        self.agents.slot_scope.as_mut()
                        && *m == from
                    {
                        *m = new_name.clone();
                    }
                    self.update_state(move |s| s.agents.rename_hc_machine(&from, &new_name));
                    self.agents_hub().borrow_mut().refresh_machines();
                    self.notify(
                        NoticeKind::Info,
                        t!("agents-hc-rename-ok", name = m.name.as_str()),
                    );
                }
                (MachineOp::Remove, Ok(_)) => {
                    self.agents_hub().borrow_mut().refresh_machines();
                    self.notify(
                        NoticeKind::Info,
                        t!("agents-hc-remove-ok", name = name.as_str()),
                    );
                }
                (MachineOp::Rename { .. }, Err(err)) => {
                    if let Some(dialog) = self
                        .overlays
                        .form_dialog
                        .as_mut()
                        .filter(|d| matches!(d.kind, FormKind::HcMachineRename(_)))
                    {
                        dialog.running = None;
                        dialog.error = Some(err.clone());
                    } else {
                        self.notify(NoticeKind::Error, err.clone());
                    }
                }
                (_, Err(err)) => {
                    self.notify(NoticeKind::Error, err.clone());
                }
                _ => {}
            }
            self.request_redraw();
            return true;
        }
        false
    }
}

fn shell_single_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

pub(crate) fn join_posix(dir: &str, name: &str) -> String {
    let norm = winc_config::HcWorkspace::normalized_path(dir);
    if norm == "/" {
        format!("/{name}")
    } else {
        format!("{norm}/{name}")
    }
}

pub(crate) fn parent_posix(dir: &str) -> String {
    let norm = winc_config::HcWorkspace::normalized_path(dir);
    if norm == "/" {
        return "/".to_owned();
    }
    match norm.rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(idx) => norm[..idx].to_owned(),
    }
}

fn resolve_typed_posix(query: &str, home: &str) -> String {
    let trimmed = query.trim();
    if trimmed == "~" {
        return if home.is_empty() {
            "~".to_owned()
        } else {
            winc_config::HcWorkspace::normalized_path(home)
        };
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        if home.is_empty() {
            return trimmed.to_owned();
        }
        return join_posix(home, rest.trim_end_matches('/'));
    }
    winc_config::HcWorkspace::normalized_path(trimmed)
}

/// 解析 `machine.exec` 目录探测脚本输出为 `(home, current_dir, sorted_subdirs)`。
pub(crate) fn parse_remote_dir_output(stdout: &str) -> Result<(String, String, Vec<String>), String> {
    let mut home = String::new();
    let mut cur = String::new();
    let mut dirs = Vec::new();
    let mut err = None;
    for line in stdout.lines() {
        if let Some(v) = line.strip_prefix("HOME:") {
            home = winc_config::HcWorkspace::normalized_path(v);
        } else if let Some(v) = line.strip_prefix("CUR:") {
            cur = winc_config::HcWorkspace::normalized_path(v);
        } else if let Some(v) = line.strip_prefix("ERR:") {
            err = Some(v.trim().to_owned());
        } else if let Some(v) = line.strip_prefix("DIR:")
            && !v.is_empty()
            && v != "."
            && v != ".."
            && !dirs.iter().any(|existing: &String| existing == v)
        {
            dirs.push(v.to_owned());
        }
    }
    if let Some(msg) = err {
        return Err(msg);
    }
    if cur.is_empty() {
        return Err("missing current directory".to_owned());
    }
    dirs.sort_by(|a, b| {
        let ha = a.starts_with('.');
        let hb = b.starts_with('.');
        ha.cmp(&hb).then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
    });
    Ok((home, cur, dirs))
}

fn build_hc_folder_browse_rows(
    machine: &str,
    dir: &str,
    home: &str,
    listing: &RemoteDirListing,
    query_raw: &str,
    query: &str,
) -> Vec<HcMachineRow> {
    let mut rows = Vec::new();
    let is_abs_or_tilde = query_raw.starts_with('/') || query_raw == "~" || query_raw.starts_with("~/");

    if is_abs_or_tilde {
        let resolved = resolve_typed_posix(query_raw, home);
        rows.push(HcMachineRow {
            kind: HcMachineRowKind::EnterFolder {
                machine: machine.to_owned(),
                path: resolved.clone(),
            },
            label: t!("agents-hc-browse-goto", path = resolved.as_str()),
            detail: machine.to_owned(),
            status: None,
        });
        if resolved.starts_with('/') {
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::SelectFolder {
                    machine: machine.to_owned(),
                    path: resolved.clone(),
                },
                label: t!("agents-hc-browse-select-current", path = resolved.as_str()),
                detail: machine.to_owned(),
                status: None,
            });
        }
    }

    match listing {
        RemoteDirListing::Loading => {
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::RetryBrowse {
                    machine: machine.to_owned(),
                    path: dir.to_owned(),
                },
                label: t!("agents-hc-browse-loading", machine = machine),
                detail: dir.to_owned(),
                status: None,
            });
        }
        RemoteDirListing::Error(err) => {
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::RetryBrowse {
                    machine: machine.to_owned(),
                    path: dir.to_owned(),
                },
                label: t!("agents-hc-browse-retry").to_owned(),
                detail: err.clone(),
                status: Some((
                    t!("agents-machine-unreachable").to_owned(),
                    HcMachineTone::Err,
                )),
            });
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::BackToMachines,
                label: t!("agents-hc-back").to_owned(),
                detail: String::new(),
                status: None,
            });
        }
        RemoteDirListing::Ready(dirs) => {
            if !is_abs_or_tilde {
                let norm = winc_config::HcWorkspace::normalized_path(dir);
                rows.push(HcMachineRow {
                    kind: HcMachineRowKind::SelectFolder {
                        machine: machine.to_owned(),
                        path: norm.clone(),
                    },
                    label: t!("agents-hc-browse-select-current", path = norm.as_str()),
                    detail: machine.to_owned(),
                    status: None,
                });
                if norm != "/" && query.is_empty() {
                    let parent = parent_posix(&norm);
                    rows.push(HcMachineRow {
                        kind: HcMachineRowKind::EnterFolder {
                            machine: machine.to_owned(),
                            path: parent,
                        },
                        label: "..".to_owned(),
                        detail: t!("agents-hc-browse-parent").to_owned(),
                        status: None,
                    });
                }
            }
            for sub in dirs {
                if !query.is_empty() && !is_abs_or_tilde && !sub.to_ascii_lowercase().contains(query) {
                    continue;
                }
                let next = join_posix(dir, sub);
                rows.push(HcMachineRow {
                    kind: HcMachineRowKind::EnterFolder {
                        machine: machine.to_owned(),
                        path: next,
                    },
                    label: sub.clone(),
                    detail: String::new(),
                    status: None,
                });
            }
            rows.push(HcMachineRow {
                kind: HcMachineRowKind::BackToMachines,
                label: t!("agents-hc-back").to_owned(),
                detail: String::new(),
                status: None,
            });
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::snapshot;

    fn sample_machine(name: &str, state: MachineState) -> Machine {
        Machine {
            name: name.into(),
            target: format!("u@{name}"),
            host: format!("{name}-host"),
            id: format!("id-{name}"),
            state,
            version: "0.1.23".into(),
            via: false,
            temporary: false,
            session: None,
            why: None,
            since_ms: None,
        }
    }

    #[test]
    fn machine_monogram_formats_ip_and_names() {
        assert_eq!(machine_monogram("10.36.30.35"), "35");
        assert_eq!(machine_monogram("10.0.0.7"), "7");
        assert_eq!(machine_monogram("cage"), "CA");
        assert_eq!(machine_monogram("dev-box"), "DE");
        assert_eq!(machine_monogram("---"), "HC");
    }

    #[test]
    fn add_and_rename_dialog_validation_rules() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents_hub()
            .borrow_mut()
            .set_machines_for_test(vec![sample_machine("cage", MachineState::Connected)]);

        assert!(!app.hc_machine_add_plan("", "", "").enabled);
        assert!(app.hc_machine_add_plan("u@vps", "", "").enabled);
        assert!(!app.hc_machine_add_plan("u@vps", "bad/name", "").enabled);
        assert!(!app.hc_machine_add_plan("u@vps", "cage", "").enabled);
        assert!(!app.hc_machine_add_plan("u@vps", "x", "fly ssh console").enabled);
        assert!(!app.hc_machine_add_plan("", "", "fly ssh console").enabled);
        assert!(app.hc_machine_add_plan("", "flybox", "fly ssh console").enabled);

        assert!(!app.hc_machine_rename_plan("cage", "cage").enabled);
        assert!(!app.hc_machine_rename_plan("cage", "").enabled);
        assert!(!app.hc_machine_rename_plan("cage", "a/b").enabled);
        assert!(!app.hc_machine_rename_plan("cage", "a b").enabled);
        assert!(app.hc_machine_rename_plan("cage", "sandbox").enabled);
    }

    #[test]
    fn picker_lists_machines_and_drills_into_detail() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        // 避免单元测试启动真实登录 shell / hc 守护进程。
        app.agents.connected = true;
        app.agents_hub().borrow_mut().set_machines_for_test(vec![
            sample_machine("10.36.30.35", MachineState::NeedsLogin),
            sample_machine("cage", MachineState::Connected),
        ]);
        app.open_hc_machines_picker();
        let rows = &app.overlays.picker.hc_machines().unwrap().rows;
        // 已连接的排在需登录之前。
        assert!(matches!(&rows[0].kind, HcMachineRowKind::Machine(n) if n == "cage"));
        assert!(matches!(&rows[1].kind, HcMachineRowKind::Machine(n) if n == "10.36.30.35"));

        // 选中需登录的机器进入详情后，登录操作排在最前。
        app.overlays.picker.selected = 1;
        app.hc_machines_picker_accept();
        let detail = app.overlays.picker.hc_machines().unwrap();
        assert_eq!(detail.stage, HcMachineStage::Machine("10.36.30.35".into()));
        assert!(matches!(&detail.rows[0].kind, HcMachineRowKind::Login(n) if n == "10.36.30.35"));

        // 返回列表。
        assert!(app.hc_machines_picker_back());
        assert_eq!(
            app.overlays.picker.hc_machines().unwrap().stage,
            HcMachineStage::Machines
        );
    }

    #[test]
    fn parses_remote_dir_output_and_posix_helpers() {
        assert_eq!(join_posix("/", "app"), "/app");
        assert_eq!(join_posix("/home/u/", "my proj"), "/home/u/my proj");
        assert_eq!(parent_posix("/home/u/app"), "/home/u");
        assert_eq!(parent_posix("/app"), "/");
        assert_eq!(parent_posix("/"), "/");
        assert_eq!(resolve_typed_posix("~/work/", "/home/u"), "/home/u/work");

        let ok = "HOME:/home/u\nCUR:/home/u/code/\nDIR:.git\nDIR:zeta\nDIR:Alpha\nDIR:Alpha\nDIR:my dir\n";
        let (home, cur, dirs) = parse_remote_dir_output(ok).unwrap();
        assert_eq!(home, "/home/u");
        assert_eq!(cur, "/home/u/code");
        assert_eq!(dirs, vec!["Alpha", "my dir", "zeta", ".git"]);

        let err = "HOME:/home/u\nERR:cannot access /nope\n";
        assert_eq!(parse_remote_dir_output(err).unwrap_err(), "cannot access /nope");
    }

    #[test]
    fn folder_picker_stage_and_browse_rows() {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        app.agents_hub()
            .borrow_mut()
            .set_machines_for_test(vec![sample_machine("cage", MachineState::Connected)]);

        app.open_hc_folder_picker();
        assert!(app.overlays.picker.hc_machines().unwrap().pick_folder);

        // 进入浏览层级并直接注入 Ready 目录列表。
        if let Some(list) = app.overlays.picker.hc_machines_mut() {
            list.stage = HcMachineStage::BrowseFolder {
                machine: "cage".into(),
                dir: "/home/cage".into(),
                home: "/home/cage".into(),
                listing: RemoteDirListing::Ready(vec!["proj".into(), "docs".into()]),
            };
        }
        app.hc_machines_picker_refresh();
        let rows = &app.overlays.picker.hc_machines().unwrap().rows;
        assert!(matches!(
            &rows[0].kind,
            HcMachineRowKind::SelectFolder { machine, path }
            if machine == "cage" && path == "/home/cage"
        ));
        assert!(matches!(
            &rows[1].kind,
            HcMachineRowKind::EnterFolder { path, .. } if path == "/home"
        ));
        assert!(app.hc_machines_picker_back());
        assert_eq!(
            app.overlays.picker.hc_machines().unwrap().stage,
            HcMachineStage::Machines
        );
    }
}
