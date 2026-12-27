//! 底栏圆点代表的工作区：本机目录、固定的 HC 目录和 HC 机器，以及它们的忙闲。

use std::path::PathBuf;
use std::rc::Rc;

use winc_agent::{MachineState, State, Terminal};
use winc_config::HcWorkspace;
use winc_i18n::t;

use super::{AgentScope, AgentTarget, ownership};
use crate::app::App;

/// 底栏上的一个工作区。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SpaceKind {
    /// 所有工作区。
    All,
    /// 本机目录。
    Local(PathBuf),
    /// 固定的 HC 远端目录。
    Remote(HcWorkspace),
    /// HC 远端机器。
    Machine(String),
}

/// 一个工作区和它的忙闲。
#[derive(Debug, Clone)]
pub(crate) struct Space {
    /// 是哪个工作区。
    pub(crate) kind: SpaceKind,
    /// 显示的名称。
    pub(crate) name: String,
    /// 等用户处理的 agent 数量。
    pub(crate) waiting: usize,
    /// 正在运行的 agent 数量。
    pub(crate) running: usize,
    /// 停放期间有确认框在等用户。
    pub(crate) alert: bool,
    /// 远端机器的连接状态。
    pub(crate) machine: Option<MachineState>,
    /// 现在显示的就是它。
    pub(crate) current: bool,
}

impl Space {
    /// 点击圆点时执行的操作。
    pub(crate) fn target(&self) -> AgentTarget {
        match &self.kind {
            SpaceKind::All => AgentTarget::Overview,
            SpaceKind::Local(root) => AgentTarget::Workspace(root.clone()),
            SpaceKind::Remote(ws) => AgentTarget::HcWorkspace(ws.clone()),
            SpaceKind::Machine(name) => AgentTarget::Machine(name.clone()),
        }
    }

    /// 是否有事等用户处理：agent 在等、确认框在等，或机器要重新登录。
    pub(crate) fn needs_user(&self) -> bool {
        self.waiting > 0 || self.alert || self.machine == Some(MachineState::NeedsLogin)
    }
}

impl App {
    /// 返回底栏的全部工作区，按显示顺序：所有工作区、本机目录、HC 目录、HC 机器。
    pub(crate) fn agent_spaces(&self) -> Rc<Vec<Space>> {
        let key = self.agent_lists_key();
        self.agents.spaces_cache.get_or(key, || self.build_spaces())
    }

    fn build_spaces(&self) -> Vec<Space> {
        let locals = self.agents_workspaces_canon();
        let remotes = self.state.agents.hc_workspaces.clone();
        let machines = self.hc_all_machines();
        let scope = &self.agents.scope;
        let here = self.editor.root().map(ownership::canonical);
        let alerts: Vec<PathBuf> = (self.link.shared.parked_alerts.borrow().iter())
            .map(|p| ownership::canonical(p))
            .collect();
        let state_of = |name: &str| {
            (machines.iter())
                .find(|(n, _)| n == name)
                .and_then(|(_, m)| m.as_ref().map(|m| m.state.clone()))
        };
        let space = |kind: SpaceKind, name: String, current: bool| Space {
            kind,
            name,
            waiting: 0,
            running: 0,
            alert: false,
            machine: None,
            current,
        };

        let mut out = vec![space(
            SpaceKind::All,
            t!("agents-all-workspaces").to_owned(),
            *scope == AgentScope::All,
        )];
        for (root, canon) in &locals {
            let name = root.file_name().map_or_else(
                || root.to_string_lossy().into_owned(),
                |n| n.to_string_lossy().into_owned(),
            );
            let current = *scope == AgentScope::CurrentWorkspace && here.as_ref() == Some(canon);
            let mut item = space(SpaceKind::Local(root.clone()), name, current);
            item.alert = alerts.contains(canon);
            out.push(item);
        }
        for ws in &remotes {
            let name = format!("{} · {}", ws.folder_name(), ws.machine);
            let current = matches!(scope, AgentScope::RemoteWorkspace(w) if w == ws);
            let mut item = space(SpaceKind::Remote(ws.clone()), name, current);
            item.machine = state_of(&ws.machine);
            out.push(item);
        }
        for (name, _) in &machines {
            let current = matches!(scope, AgentScope::Machine(m) if m == name);
            let mut item = space(SpaceKind::Machine(name.clone()), name.clone(), current);
            item.machine = state_of(name);
            out.push(item);
        }

        let candidates: Vec<Terminal> = {
            let hub = self.agents_hub();
            let hub = hub.borrow();
            let reg = hub.registry();
            (reg.iter())
                .filter(|t| winc_agent::tree::is_candidate(t, reg.terminals()))
                .cloned()
                .collect()
        };
        for term in &candidates {
            let state = term.state();
            let (waiting, running) = (
                state.needs_attention() && !self.agent_snoozed(term),
                state == State::Working,
            );
            if !waiting && !running {
                continue;
            }
            let owner = self.space_of(term, &locals, &remotes);
            for item in &mut out {
                if item.kind == SpaceKind::All || Some(&item.kind) == owner.as_ref() {
                    item.waiting += usize::from(waiting);
                    item.running += usize::from(running);
                }
            }
        }
        out
    }

    /// 返回 `term` 属于哪个工作区；不在列出的目录和机器里时为 `None`。
    fn space_of(
        &self,
        term: &Terminal,
        locals: &[(PathBuf, PathBuf)],
        remotes: &[HcWorkspace],
    ) -> Option<SpaceKind> {
        if let Some(machine) = term.machine() {
            let (root, cwd) = {
                let hub = self.agents_hub();
                let hub = hub.borrow();
                let (root, _, cwd) = ownership::root_info(term, hub.registry());
                (root, cwd)
            };
            let ws = ownership::resolve_hc_workspace_owner(&root, &cwd, remotes);
            return Some(match ws {
                Some(ws) => SpaceKind::Remote(ws),
                None => SpaceKind::Machine(machine.to_owned()),
            });
        }
        let owner = ownership::canonical(&self.agent_owner_in(term, locals)?);
        (locals.iter())
            .find(|(_, canon)| *canon == owner)
            .map(|(root, _)| SpaceKind::Local(root.clone()))
    }

    /// 侧栏头部显示的名称：现在显示的是哪个工作区。
    pub(crate) fn agent_scope_title(&self) -> String {
        match &self.agents.scope {
            AgentScope::All => t!("agents-all-workspaces").to_owned(),
            AgentScope::RemoteWorkspace(ws) => ws.folder_name().to_owned(),
            AgentScope::Machine(name) => name.clone(),
            AgentScope::CurrentWorkspace => (self.editor.root())
                .and_then(|p| p.file_name())
                .map_or_else(
                    || t!("agents-no-folder").to_owned(),
                    |n| n.to_string_lossy().into_owned(),
                ),
        }
    }
}
