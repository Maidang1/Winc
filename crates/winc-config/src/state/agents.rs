//! Agent 看板与工作区栏的持久化状态：已看过的记录、每个工作区的派发树面板开关与宽度、
//! 工作区栏顺序，以及现场中保存的 agent 终端地址。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::Json;

/// 已看过记录的最大条数（防止 `state.json` 随时间无限增长）。
pub const MAX_SEEN_AGENTS: usize = 256;

/// 工作区栏最多保存的工作区数量。
pub const MAX_WORKSPACES: usize = 32;

/// 持久化在左侧工作区栏中的 HC 远端工作区（机器名 + 远端 POSIX 目录）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HcWorkspace {
    /// `hc` 中的远端机器名称，例如 `10.36.30.35` 或 `cage`。
    pub machine: String,
    /// 远端规范化目录路径（除 `/` 外不带末尾斜杠）。
    pub path: String,
}

impl HcWorkspace {
    /// 规整远端路径：去除首尾空白及多余的末尾 `/`（根目录保留 `/`）。
    #[must_use]
    pub fn normalized_path(raw: &str) -> String {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "/" {
            return "/".to_owned();
        }
        let stripped = trimmed.trim_end_matches('/');
        if stripped.is_empty() {
            "/".to_owned()
        } else {
            stripped.to_owned()
        }
    }

    /// 返回用于在界面上展示的目录简称（根目录时回退为机器名）。
    #[must_use]
    pub fn folder_name(&self) -> &str {
        if self.path == "/" {
            return self.machine.as_str();
        }
        self.path
            .rsplit('/')
            .find(|seg| !seg.is_empty())
            .unwrap_or(self.machine.as_str())
    }
}

/// Agent 看板的持久化状态。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentsState {
    /// 已看过的节点记录：`(address, created_ms, turn)`，按最近更新排在末尾。
    pub seen: Vec<(String, u64, u64)>,
    /// 各工作区的派发树面板是否展开。
    pub panel_open: BTreeMap<PathBuf, bool>,
    /// 各工作区的派发树面板宽度（逻辑像素）。
    pub panel_width: BTreeMap<PathBuf, f32>,
    /// 固定在左侧工作区栏中的 HC 远端工作区。
    pub hc_workspaces: Vec<HcWorkspace>,
}

impl AgentsState {
    /// 是否没有需要写入文件的内容。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.seen.is_empty()
            && self.panel_open.is_empty()
            && self.panel_width.is_empty()
            && self.hc_workspaces.is_empty()
    }

    /// 把 `(machine, path)` 加入左侧工作区栏（去重且不超过 [`MAX_WORKSPACES`]）。
    pub fn remember_hc_workspace(&mut self, machine: &str, path: &str) {
        let machine = machine.trim();
        if machine.is_empty() {
            return;
        }
        let ws = HcWorkspace {
            machine: machine.to_owned(),
            path: HcWorkspace::normalized_path(path),
        };
        if !self.hc_workspaces.contains(&ws) && self.hc_workspaces.len() < MAX_WORKSPACES {
            self.hc_workspaces.push(ws);
        }
    }

    /// 从左侧工作区栏移除指定的 HC 远端工作区。
    pub fn remove_hc_workspace(&mut self, machine: &str, path: &str) {
        let norm = HcWorkspace::normalized_path(path);
        self.hc_workspaces
            .retain(|w| !(w.machine == machine && w.path == norm));
    }

    /// 远端机器改名后同步更新已保存的 HC 远端工作区引用。
    pub fn rename_hc_machine(&mut self, old: &str, new: &str) {
        let new = new.trim();
        if new.is_empty() || old == new {
            return;
        }
        let mut next = Vec::with_capacity(self.hc_workspaces.len());
        for mut ws in self.hc_workspaces.drain(..) {
            if ws.machine == old {
                ws.machine = new.to_owned();
            }
            if !next.contains(&ws) {
                next.push(ws);
            }
        }
        self.hc_workspaces = next;
    }

    /// 记录 `(address, created_ms)` 在第 `turn` 轮已看过。
    pub fn mark_seen(&mut self, address: &str, created_ms: u64, turn: u64) {
        if address.is_empty() {
            return;
        }
        self.seen
            .retain(|(a, c, _)| !(a == address && *c == created_ms));
        self.seen.push((address.to_owned(), created_ms, turn));
        if self.seen.len() > MAX_SEEN_AGENTS {
            let drop_n = self.seen.len() - MAX_SEEN_AGENTS;
            self.seen.drain(0..drop_n);
        }
    }

    /// 记录工作区 `root` 的派发树面板是否展开。
    pub fn set_panel_open(&mut self, root: &Path, open: bool) {
        self.panel_open.insert(root.to_path_buf(), open);
    }

    /// 记录工作区 `root` 的派发树面板宽度。
    pub fn set_panel_width(&mut self, root: &Path, width: f32) {
        if width.is_finite() && width > 0.0 {
            self.panel_width.insert(root.to_path_buf(), width);
        }
    }
}

/// 从 `root` 读取 `workspaces` 列表（保持顺序，去重）。
pub(super) fn read_workspaces(root: &BTreeMap<String, Json>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for item in root
        .get("workspaces")
        .and_then(Json::as_array)
        .unwrap_or_default()
    {
        let Some(s) = item.as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let path = PathBuf::from(s);
        if !out.contains(&path) && out.len() < MAX_WORKSPACES {
            out.push(path);
        }
    }
    out
}

/// 把工作区列表序列化为 JSON 数组。
pub(super) fn workspaces_json(workspaces: &[PathBuf]) -> Json {
    Json::Array(
        workspaces
            .iter()
            .map(|p| Json::String(p.to_string_lossy().into_owned()))
            .collect(),
    )
}

/// 从 `root` 读取 `agents` 对象。
pub(super) fn read_agents_state(root: &BTreeMap<String, Json>) -> AgentsState {
    let Some(obj) = root.get("agents").and_then(Json::as_object) else {
        return AgentsState::default();
    };
    let mut seen = Vec::new();
    for item in obj
        .get("seen")
        .and_then(Json::as_array)
        .unwrap_or_default()
    {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(addr) = entry.get("address").and_then(Json::as_str) else {
            continue;
        };
        if addr.is_empty() {
            continue;
        }
        let Some(created_ms) = entry
            .get("createdMs")
            .and_then(Json::as_number)
            .filter(|n| *n >= 0.0 && n.fract() == 0.0)
        else {
            continue;
        };
        let turn = entry
            .get("turn")
            .and_then(Json::as_number)
            .filter(|n| *n >= 0.0 && n.fract() == 0.0)
            .unwrap_or(0.0);
        seen.push((addr.to_owned(), created_ms as u64, turn as u64));
    }
    if seen.len() > MAX_SEEN_AGENTS {
        let drop_n = seen.len() - MAX_SEEN_AGENTS;
        seen.drain(0..drop_n);
    }

    let panel_open = obj
        .get("panelOpen")
        .and_then(Json::as_object)
        .map(|items| {
            items
                .iter()
                .filter_map(|(k, v)| (!k.is_empty()).then_some((PathBuf::from(k), v.as_bool()?)))
                .collect()
        })
        .unwrap_or_default();

    let panel_width = obj
        .get("panelWidth")
        .and_then(Json::as_object)
        .map(|items| {
            items
                .iter()
                .filter_map(|(k, v)| {
                    let w = v.as_number().filter(|n| n.is_finite() && *n > 0.0)? as f32;
                    (!k.is_empty()).then_some((PathBuf::from(k), w))
                })
                .collect()
        })
        .unwrap_or_default();

    let mut hc_workspaces = Vec::new();
    for item in obj
        .get("hcWorkspaces")
        .and_then(Json::as_array)
        .unwrap_or_default()
    {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(machine) = entry
            .get("machine")
            .and_then(Json::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let path = entry
            .get("path")
            .and_then(Json::as_str)
            .map_or_else(|| "/".to_owned(), HcWorkspace::normalized_path);
        let ws = HcWorkspace {
            machine: machine.to_owned(),
            path,
        };
        if !hc_workspaces.contains(&ws) && hc_workspaces.len() < MAX_WORKSPACES {
            hc_workspaces.push(ws);
        }
    }

    AgentsState {
        seen,
        panel_open,
        panel_width,
        hc_workspaces,
    }
}

/// 把 [`AgentsState`] 序列化为 JSON 对象；为空时返回 `None`。
pub(super) fn agents_state_json(state: &AgentsState) -> Option<Json> {
    if state.is_empty() {
        return None;
    }
    let mut fields = Vec::new();
    if !state.seen.is_empty() {
        let entries = state
            .seen
            .iter()
            .map(|(addr, created_ms, turn)| {
                Json::object(vec![
                    ("address", Json::String(addr.clone())),
                    ("createdMs", Json::Number(*created_ms as f64)),
                    ("turn", Json::Number(*turn as f64)),
                ])
            })
            .collect();
        fields.push(("seen", Json::Array(entries)));
    }
    if !state.panel_open.is_empty() {
        let map = state
            .panel_open
            .iter()
            .map(|(p, open)| (p.to_string_lossy().into_owned(), Json::Bool(*open)))
            .collect();
        fields.push(("panelOpen", Json::Object(map)));
    }
    if !state.panel_width.is_empty() {
        let map = state
            .panel_width
            .iter()
            .map(|(p, w)| (p.to_string_lossy().into_owned(), Json::Number(f64::from(*w))))
            .collect();
        fields.push(("panelWidth", Json::Object(map)));
    }
    if !state.hc_workspaces.is_empty() {
        let entries = state
            .hc_workspaces
            .iter()
            .map(|ws| {
                Json::object(vec![
                    ("machine", Json::String(ws.machine.clone())),
                    ("path", Json::String(ws.path.clone())),
                ])
            })
            .collect();
        fields.push(("hcWorkspaces", Json::Array(entries)));
    }
    Some(Json::object(fields))
}

/// 从现场 JSON 中读取保存的 agent 地址列表。
pub(super) fn read_session_agents(s: &BTreeMap<String, Json>) -> Vec<String> {
    s.get("agents")
        .and_then(Json::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(Json::as_str)
        .filter(|a| !a.is_empty())
        .map(str::to_owned)
        .collect()
}

/// 把现场中的 agent 地址列表序列化为 JSON；为空时返回 `None`。
pub(super) fn session_agents_json(agents: &[String]) -> Option<Json> {
    if agents.is_empty() {
        return None;
    }
    Some(Json::Array(
        agents.iter().cloned().map(Json::String).collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::State;

    #[test]
    fn workspaces_and_agents_state_roundtrip() {
        let mut state = State::default();
        state.remember_workspace(Path::new("/repo/a"));
        state.remember_workspace(Path::new("/repo/b"));
        state.remember_workspace(Path::new("/repo/a"));
        assert_eq!(
            state.workspaces,
            vec![PathBuf::from("/repo/a"), PathBuf::from("/repo/b")]
        );
        state.agents.mark_seen("t1", 100, 1);
        state.agents.mark_seen("t1", 100, 3);
        state.agents.set_panel_open(Path::new("/repo/a"), false);
        state.agents.set_panel_width(Path::new("/repo/a"), 320.0);

        let mut session = crate::Session {
            folder: PathBuf::from("/repo/a"),
            agents: vec!["t7".into(), "t9".into()],
            ..crate::Session::default()
        };
        session.tabs.clear();
        state.set_session(session);

        let parsed = State::parse(&state.to_json());
        assert_eq!(parsed.workspaces, state.workspaces);
        assert_eq!(parsed.agents.seen, vec![("t1".into(), 100, 3)]);
        assert_eq!(
            parsed.agents.panel_open.get(Path::new("/repo/a")),
            Some(&false)
        );
        assert_eq!(
            parsed.agents.panel_width.get(Path::new("/repo/a")),
            Some(&320.0)
        );
        assert_eq!(
            parsed.session_for(Path::new("/repo/a")).unwrap().agents,
            vec!["t7", "t9"]
        );

        let mut after = parsed;
        after.remove_workspace(Path::new("/repo/a"));
        assert_eq!(after.workspaces, vec![PathBuf::from("/repo/b")]);
    }

    #[test]
    fn hc_workspaces_roundtrip_rename_and_remove() {
        let mut state = State::default();
        state.agents.remember_hc_workspace("10.36.30.35", "/data00/app/");
        state.agents.remember_hc_workspace("10.36.30.35", "/data00/app");
        state.agents.remember_hc_workspace("cage", "/");
        assert_eq!(state.agents.hc_workspaces.len(), 2);
        assert_eq!(state.agents.hc_workspaces[0].folder_name(), "app");
        assert_eq!(state.agents.hc_workspaces[1].folder_name(), "cage");

        let parsed = State::parse(&state.to_json());
        assert_eq!(parsed.agents.hc_workspaces, state.agents.hc_workspaces);

        let mut updated = parsed;
        updated.agents.rename_hc_machine("10.36.30.35", "devbox");
        assert_eq!(updated.agents.hc_workspaces[0].machine, "devbox");
        updated.agents.remove_hc_workspace("devbox", "/data00/app/");
        assert_eq!(updated.agents.hc_workspaces.len(), 1);
        assert_eq!(updated.agents.hc_workspaces[0].machine, "cage");
    }
}
