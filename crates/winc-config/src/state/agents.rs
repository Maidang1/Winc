//! Agent 工作台的持久化状态：已看过的记录、每个工作区停在哪个列表、底色和并排比例、
//! 工作区的顺序，以及现场中保存的 agent 终端地址。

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

/// 单条会话的侧栏偏好。地址可能被复用，只在创建时间也相符时生效。
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct SessionListEntry {
    created_ms: u64,
    /// 是否置顶。
    pub pinned: bool,
    /// 自定义分组名，空字符串表示未分组。
    pub group: String,
    /// 唤醒时刻（Unix 毫秒），0 表示没有延后。
    pub wake_ms: u64,
}

fn group_name(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect()
}

/// Agent 看板的持久化状态。
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentsState {
    /// 新打开的本地 Agent 默认显示聊天，用户手动选择终端后记住偏好。
    pub prefer_terminal: bool,
    /// 已看过的节点记录：`(address, created_ms, turn)`，按最近更新排在末尾。
    pub seen: Vec<(String, u64, u64)>,
    /// 按终端地址保存的侧栏偏好。
    pub session_list: BTreeMap<String, SessionListEntry>,
    /// 各工作区的侧栏是否停在文件列表；没有记录时停在 Agent 列表。
    pub sidebar_files: BTreeMap<PathBuf, bool>,
    /// 各工作区使用的底色序号；键是本机路径，或 `hc:机器/路径` 形式的远端工作区。
    pub tint: BTreeMap<String, u8>,
    /// 各工作区「会话 + 代码」并排时会话所占的比例。
    pub split_ratio: BTreeMap<PathBuf, f32>,
    /// 固定在左侧工作区栏中的 HC 远端工作区。
    pub hc_workspaces: Vec<HcWorkspace>,
}

impl AgentsState {
    /// 是否没有需要写入文件的内容。
    #[must_use]
    pub fn is_empty(&self) -> bool {
        !self.prefer_terminal
            && self.seen.is_empty()
            && self.session_list.is_empty()
            && self.sidebar_files.is_empty()
            && self.tint.is_empty()
            && self.split_ratio.is_empty()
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

    /// 查询会话的列表偏好，防止重用地址的会话继承旧偏好。
    #[must_use]
    pub fn session_entry(&self, addr: &str, created_ms: u64) -> Option<&SessionListEntry> {
        self.session_list
            .get(addr)
            .filter(|e| e.created_ms == created_ms)
    }

    /// 只更新指定的偏好。清除最后一项偏好后移除记录。
    pub fn update_session_entry(
        &mut self,
        addr: &str,
        created_ms: u64,
        edit: impl FnOnce(&mut SessionListEntry),
    ) {
        if addr.is_empty() {
            return;
        }
        let mut entry = self
            .session_entry(addr, created_ms)
            .cloned()
            .unwrap_or_default();
        entry.created_ms = created_ms;
        edit(&mut entry);
        entry.group = group_name(&entry.group);
        if entry.pinned || !entry.group.is_empty() || entry.wake_ms != 0 {
            self.session_list.insert(addr.to_owned(), entry);
        } else {
            self.session_list.remove(addr);
        }
    }

    /// 记录工作区 `root` 的侧栏停在文件列表（`files`）还是 Agent 列表。
    pub fn set_sidebar_files(&mut self, root: &Path, files: bool) {
        self.sidebar_files.insert(root.to_path_buf(), files);
    }

    /// 记录工作区 `key` 使用的底色序号。
    pub fn set_tint(&mut self, key: &str, swatch: u8) {
        if !key.is_empty() {
            self.tint.insert(key.to_owned(), swatch);
        }
    }

    /// 记录工作区 `root` 并排时会话所占的比例。
    pub fn set_split_ratio(&mut self, root: &Path, ratio: f32) {
        if ratio > 0.0 && ratio < 1.0 {
            self.split_ratio.insert(root.to_path_buf(), ratio);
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
    for item in obj.get("seen").and_then(Json::as_array).unwrap_or_default() {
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

    // 旧版的派发树面板（`panelOpen`、`panelWidth`）已经去掉：读到时忽略，不再写入。
    let sidebar_files = read_map(obj, "sidebarFiles", |v| v.as_bool())
        .map(|(k, v)| (PathBuf::from(k), v))
        .collect();
    let tint = read_map(obj, "tint", |v| {
        let n = v.as_number()?;
        (n.fract() == 0.0 && (0.0..=255.0).contains(&n)).then_some(n as u8)
    })
    .collect();
    let split_ratio = read_map(obj, "splitRatio", |v| {
        let n = v.as_number()? as f32;
        (n > 0.0 && n < 1.0).then_some(n)
    })
    .map(|(k, v)| (PathBuf::from(k), v))
    .collect();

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

    let session_list = read_map(obj, "sessionList", |v| {
        let entry = v.as_object()?;
        let timestamp = |key: &str| {
            entry
                .get(key)?
                .as_number()
                .filter(|n| *n >= 0.0 && *n < u64::MAX as f64 && n.fract() == 0.0)
                .map(|n| n as u64)
        };
        let created_ms = timestamp("createdMs")?;
        let pinned = entry
            .get("pinned")
            .and_then(Json::as_bool)
            .unwrap_or_default();
        let group = group_name(
            entry
                .get("group")
                .and_then(Json::as_str)
                .unwrap_or_default(),
        );
        let wake_ms = timestamp("wakeMs").unwrap_or_default();
        (pinned || !group.is_empty() || wake_ms != 0).then_some(SessionListEntry {
            created_ms,
            pinned,
            group,
            wake_ms,
        })
    })
    .collect();
    AgentsState {
        prefer_terminal: obj.get("viewMode").and_then(Json::as_str) == Some("terminal"),
        seen,
        session_list,
        sidebar_files,
        tint,
        split_ratio,
        hc_workspaces,
    }
}

/// 读取 `obj` 中名为 `name` 的对象的各项；键为空或 `value` 不认识的项跳过。
fn read_map<T>(
    obj: &BTreeMap<String, Json>,
    name: &str,
    value: impl Fn(&Json) -> Option<T>,
) -> std::vec::IntoIter<(String, T)> {
    let mut out = Vec::new();
    if let Some(items) = obj.get(name).and_then(Json::as_object) {
        for (k, v) in items.iter().filter(|(k, _)| !k.is_empty()) {
            if let Some(v) = value(v) {
                out.push((k.clone(), v));
            }
        }
    }
    out.into_iter()
}

/// 把 [`AgentsState`] 序列化为 JSON 对象；为空时返回 `None`。
pub(super) fn agents_state_json(state: &AgentsState) -> Option<Json> {
    if state.is_empty() {
        return None;
    }
    let mut fields = Vec::new();
    if state.prefer_terminal {
        fields.push(("viewMode", Json::String("terminal".into())));
    }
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
    if !state.session_list.is_empty() {
        let entries = state
            .session_list
            .iter()
            .map(|(addr, entry)| {
                let mut fields = vec![("createdMs", Json::Number(entry.created_ms as f64))];
                if entry.pinned {
                    fields.push(("pinned", Json::Bool(true)));
                }
                if !entry.group.is_empty() {
                    fields.push(("group", Json::String(entry.group.clone())));
                }
                if entry.wake_ms != 0 {
                    fields.push(("wakeMs", Json::Number(entry.wake_ms as f64)));
                }
                (addr.clone(), Json::object(fields))
            })
            .collect();
        fields.push(("sessionList", Json::Object(entries)));
    }
    if !state.sidebar_files.is_empty() {
        let map = state
            .sidebar_files
            .iter()
            .map(|(p, files)| (p.to_string_lossy().into_owned(), Json::Bool(*files)))
            .collect();
        fields.push(("sidebarFiles", Json::Object(map)));
    }
    if !state.tint.is_empty() {
        let map = state
            .tint
            .iter()
            .map(|(k, swatch)| (k.clone(), Json::Number(f64::from(*swatch))))
            .collect();
        fields.push(("tint", Json::Object(map)));
    }
    if !state.split_ratio.is_empty() {
        let map = state
            .split_ratio
            .iter()
            .map(|(p, r)| {
                (
                    p.to_string_lossy().into_owned(),
                    Json::Number(f64::from(*r)),
                )
            })
            .collect();
        fields.push(("splitRatio", Json::Object(map)));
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
    fn session_list_roundtrip_and_address_reuse() {
        let mut state = State::default();
        state.agents.update_session_entry("t1", 7, |e| {
            e.pinned = true;
            e.group = "  项目 A\n".into();
            e.wake_ms = 1_800_000_000_000;
        });
        let mut parsed = State::parse(&state.to_json());
        assert_eq!(parsed.agents.session_list, state.agents.session_list);
        assert_eq!(
            parsed.agents.session_entry("t1", 7).unwrap().group,
            "项目 A"
        );
        assert!(parsed.agents.session_entry("t1", 8).is_none());
        parsed
            .agents
            .update_session_entry("t1", 8, |e| e.pinned = true);
        let entry = parsed.agents.session_entry("t1", 8).unwrap();
        assert!(entry.group.is_empty());
        assert_eq!(entry.wake_ms, 0);
        parsed
            .agents
            .update_session_entry("t1", 8, |e| e.pinned = false);
        assert!(parsed.agents.is_empty());
    }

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
        state.agents.prefer_terminal = true;
        state.agents.set_sidebar_files(Path::new("/repo/a"), true);
        state.agents.set_split_ratio(Path::new("/repo/a"), 0.375);
        state.agents.set_split_ratio(Path::new("/repo/b"), 1.5);
        state.agents.set_tint("/repo/a", 3);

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
        assert!(parsed.agents.prefer_terminal);
        assert_eq!(parsed.agents.sidebar_files, state.agents.sidebar_files);
        assert_eq!(parsed.agents.split_ratio, state.agents.split_ratio);
        assert_eq!(parsed.agents.split_ratio.len(), 1);
        assert_eq!(parsed.agents.tint.get("/repo/a"), Some(&3));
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
        state
            .agents
            .remember_hc_workspace("10.36.30.35", "/data00/app/");
        state
            .agents
            .remember_hc_workspace("10.36.30.35", "/data00/app");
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
