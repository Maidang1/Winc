//! 派发树构建：过滤候选终端、建树、断环、灰色已结束父节点、看过即收起与计数。

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::describe;
use crate::registry::Registry;
use crate::{State, Terminal};

/// 「看过就收起」记录的键：`(地址, 创建时间)`，防止服务重置后地址重复误收起。
pub type SeenKey = (String, u64);

/// 「看过就收起」记录表：`(地址, 创建时间) -> 看过时的 turn`。
pub type SeenMap = HashMap<SeenKey, u64>;

/// 派发树中的一个节点。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// 终端地址。
    pub address: String,
    /// 在树中的深度（根为 0）。
    pub depth: u16,
    /// 子节点在 [`Forest::nodes`] 中的下标。
    pub children: Vec<usize>,
    /// 父级已结束但仍有要显示的子孙，界面画成灰色虚线。
    pub ghost: bool,
    /// `parent` 指向的记录不存在，节点提升为根并标记「上级已删除」。
    pub missing_parent: bool,
}

/// 建好的派发树森林。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Forest {
    /// 全部可见节点。
    pub nodes: Vec<Node>,
    /// 根节点在 [`Forest::nodes`] 中的下标，顺序见 [`RootOrder`]。
    pub roots: Vec<usize>,
    /// 因「看过就收起」而隐藏的节点数。
    pub hidden_seen: usize,
}

/// 根节点的排列顺序。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RootOrder {
    /// 按最近状态时间倒序：刚有动静的排在最前。
    #[default]
    Recent,
    /// 按创建时间倒序：新任务在最上面，状态变化时位置不变。
    Created,
}

/// 建树选项。
pub struct TreeOptions<'a> {
    /// 是否展开已看过的节点。
    pub show_seen: bool,
    /// 当前正在终端标签中查看的节点地址；该节点不收起。
    pub open_address: Option<&'a str>,
    /// 已看过的节点记录。
    pub seen: &'a SeenMap,
    /// 根节点的排列顺序。
    pub order: RootOrder,
}

/// 筛选标签上的数量统计。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    /// 全部存活的候选节点。
    pub all: usize,
    /// 等待用户处理或出错的节点。
    pub need: usize,
    /// 正在运行、未上报或未知状态的节点。
    pub running: usize,
    /// 已完成的节点。
    pub done: usize,
}

/// 若地址形如 `machine/t7`，返回远端机器名；本机地址返回 `None`。
#[must_use]
pub fn machine_of(address: &str) -> Option<&str> {
    address
        .split_once('/')
        .map(|(m, _)| m)
        .filter(|m| !m.is_empty())
}

/// 判断地址是否属于本机终端（不含 `/`）。
#[must_use]
pub fn is_local(address: &str) -> bool {
    machine_of(address).is_none()
}

/// 判断一个终端是否应该出现在看板或总览中。
///
/// 仅展示 agent 节点（排除普通 shell 与普通进程）。
#[must_use]
pub fn is_candidate(term: &Terminal, _all: &BTreeMap<String, Terminal>) -> bool {
    describe::is_agent(term)
}

/// 从整个注册表构建派发树森林。
#[must_use]
pub fn build(registry: &Registry, opts: &TreeOptions<'_>) -> Forest {
    build_subset(registry.iter(), registry, opts)
}

/// 从指定的终端子集构建派发树森林。
///
/// 候选判断仍参考 `registry` 中的全部本机终端，避免父节点因未出现在子集中而丢失。
#[must_use]
pub fn build_subset<'a>(
    terminals: impl Iterator<Item = &'a Terminal>,
    registry: &Registry,
    opts: &TreeOptions<'_>,
) -> Forest {
    let all = registry.terminals();
    let mut candidates: BTreeMap<String, &Terminal> = BTreeMap::new();
    for term in terminals {
        if is_candidate(term, all) {
            candidates.insert(term.address.clone(), term);
        }
    }
    if candidates.is_empty() {
        return Forest::default();
    }

    // 确定父子关系；若父级是被过滤的普通 shell 但仍存在于 `all`，继续向上查找最近的
    // 候选祖先，仅当父级记录在 `all` 中确实不存在时才标记 `missing_parent`。
    let mut parent_of: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut missing_parent: HashSet<String> = HashSet::new();
    for (addr, term) in &candidates {
        let mut cur = term.parent.as_deref();
        let mut visited = HashSet::new();
        visited.insert(addr.as_str());
        let mut resolved = None;
        let mut missing = false;
        while let Some(p) = cur {
            if !visited.insert(p) {
                break;
            }
            if candidates.contains_key(p) {
                resolved = Some(p.to_owned());
                break;
            }
            if let Some(ancestor) = all.get(p) {
                cur = ancestor.parent.as_deref();
            } else {
                missing = true;
                break;
            }
        }
        parent_of.insert(addr.clone(), resolved);
        if missing {
            missing_parent.insert(addr.clone());
        }
    }

    // 检测并断开异常数据导致的循环，选择环中 `(created_ms, address)` 最小的节点提升为根。
    break_cycles(&candidates, &mut parent_of);

    let mut children_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut root_addrs: Vec<String> = Vec::new();
    for (addr, parent) in &parent_of {
        match parent {
            Some(p) => children_of.entry(p.clone()).or_default().push(addr.clone()),
            None => root_addrs.push(addr.clone()),
        }
    }

    // 根按 `opts.order` 排列；同级子节点按创建时间正序。
    root_addrs.sort_by(|a, b| {
        let ta = candidates[a];
        let tb = candidates[b];
        let key = |t: &Terminal| match opts.order {
            RootOrder::Recent => t.status_ms.unwrap_or(t.created_ms),
            RootOrder::Created => t.created_ms,
        };
        let (key_a, key_b) = (key(ta), key(tb));
        key_b
            .cmp(&key_a)
            .then_with(|| tb.created_ms.cmp(&ta.created_ms))
            .then_with(|| a.cmp(b))
    });
    for kids in children_of.values_mut() {
        kids.sort_by(|a, b| {
            let ta = candidates[a];
            let tb = candidates[b];
            ta.created_ms.cmp(&tb.created_ms).then_with(|| a.cmp(b))
        });
    }

    let mut forest = Forest::default();
    for root in root_addrs {
        if let Some(idx) = build_node(
            &root,
            0,
            &candidates,
            &children_of,
            &missing_parent,
            opts,
            &mut forest,
        ) {
            forest.roots.push(idx);
        }
    }
    forest
}

fn break_cycles(
    candidates: &BTreeMap<String, &Terminal>,
    parent_of: &mut BTreeMap<String, Option<String>>,
) {
    let addrs: Vec<String> = candidates.keys().cloned().collect();
    for start in addrs {
        let mut chain: Vec<String> = Vec::new();
        let mut pos: HashMap<String, usize> = HashMap::new();
        let mut cur = start;
        loop {
            if let Some(&idx) = pos.get(&cur) {
                let cycle = &chain[idx..];
                if let Some(break_at) = cycle.iter().min_by(|a, b| {
                    let ta = candidates[*a];
                    let tb = candidates[*b];
                    ta.created_ms.cmp(&tb.created_ms).then_with(|| a.cmp(b))
                }) {
                    parent_of.insert(break_at.clone(), None);
                }
                break;
            }
            pos.insert(cur.clone(), chain.len());
            chain.push(cur.clone());
            match parent_of.get(&cur).and_then(Option::as_deref) {
                Some(p) => cur = p.to_owned(),
                None => break,
            }
        }
    }
}

fn is_seen_collapsed(term: &Terminal, opts: &TreeOptions<'_>) -> bool {
    if opts.show_seen || opts.open_address == Some(term.address.as_str()) {
        return false;
    }
    if !matches!(term.state(), State::Done | State::Exited) {
        return false;
    }
    opts.seen
        .get(&(term.address.clone(), term.created_ms))
        .is_some_and(|&seen_turn| seen_turn == term.turn)
}

#[allow(clippy::too_many_arguments)]
fn build_node(
    addr: &str,
    depth: u16,
    candidates: &BTreeMap<String, &Terminal>,
    children_of: &HashMap<String, Vec<String>>,
    missing_parent: &HashSet<String>,
    opts: &TreeOptions<'_>,
    forest: &mut Forest,
) -> Option<usize> {
    let term = candidates[addr];
    let mut kept_children = Vec::new();
    if let Some(kids) = children_of.get(addr) {
        for kid in kids {
            if let Some(idx) = build_node(
                kid,
                depth.saturating_add(1),
                candidates,
                children_of,
                missing_parent,
                opts,
                forest,
            ) {
                kept_children.push(idx);
            }
        }
    }

    if is_seen_collapsed(term, opts) && kept_children.is_empty() {
        forest.hidden_seen += 1;
        return None;
    }

    let idx = forest.nodes.len();
    forest.nodes.push(Node {
        address: addr.to_owned(),
        depth,
        children: kept_children,
        ghost: !term.live,
        missing_parent: missing_parent.contains(addr),
    });
    Some(idx)
}

/// 统计满足 `filter` 的存活候选节点在各筛选标签下的数量。
#[must_use]
pub fn counts(registry: &Registry, filter: impl Fn(&Terminal) -> bool) -> Counts {
    let all = registry.terminals();
    let mut out = Counts::default();
    for term in registry.iter() {
        if !is_candidate(term, all) || !filter(term) {
            continue;
        }
        match term.state() {
            State::Exited => continue,
            State::Blocked(_) | State::Error => out.need += 1,
            State::Working | State::Unreported | State::Unknown => out.running += 1,
            State::Done => out.done += 1,
            State::Idle => {}
        }
        out.all += 1;
    }
    out
}

/// 沿 `parent` 向上查找根节点的地址（带防环保护）。
#[must_use]
pub fn root_address<'a>(registry: &'a Registry, address: &'a str) -> &'a str {
    let mut cur = address;
    let mut visited = HashSet::new();
    while visited.insert(cur) {
        let Some(parent) = registry.get(cur).and_then(|t| t.parent.as_deref()) else {
            break;
        };
        if !registry.terminals().contains_key(parent) {
            break;
        }
        cur = parent;
    }
    cur
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Foreground, Status};
    use std::path::PathBuf;

    fn term(address: &str, parent: Option<&str>, created_ms: u64) -> Terminal {
        Terminal {
            address: address.into(),
            parent: parent.map(str::to_owned),
            name: None,
            argv: vec!["zsh".into()],
            cwd: PathBuf::from("/repo"),
            foreground: None,
            title: String::new(),
            reported: false,
            status: None,
            status_ms: None,
            created_ms,
            live: true,
            exit_code: None,
            turn: 0,
        }
    }

    fn with_status(mut t: Terminal, app: &str, state: &str, status_ms: u64, turn: u64) -> Terminal {
        t.reported = true;
        t.status = Some(Status {
            app: Some(app.into()),
            state: state.into(),
            kind: None,
            title: None,
            msg: None,
        });
        t.status_ms = Some(status_ms);
        t.turn = turn;
        t
    }

    fn opts<'a>(seen: &'a SeenMap, show_seen: bool) -> TreeOptions<'a> {
        TreeOptions {
            show_seen,
            open_address: None,
            seen,
            order: RootOrder::Recent,
        }
    }

    #[test]
    fn filters_out_plain_shells_and_keeps_only_agents() {
        let mut reg = Registry::new();
        let plain_shell = term("t1", None, 1);
        let mut sticky_idle_zsh = term("t1b", None, 1);
        sticky_idle_zsh.reported = true;
        sticky_idle_zsh.foreground = Some(Foreground {
            name: "zsh".into(),
            argv: vec!["/bin/zsh".into(), "-l".into()],
            cwd: PathBuf::from("/repo"),
            pid: None,
        });
        let mut finished_zsh = term("t1c", None, 1);
        finished_zsh.reported = true;
        finished_zsh.live = false;

        let mut known_fg = term("t2", None, 2);
        known_fg.foreground = Some(Foreground {
            name: "claude".into(),
            argv: vec!["claude".into()],
            cwd: PathBuf::from("/repo"),
            pid: None,
        });
        let parent_shell = term("t3", None, 3);
        let child_shell = term("t4", Some("t3"), 4);
        let mut child_agent_under_shell =
            with_status(term("t5", Some("t3"), 5), "claude", "working", 40, 0);
        child_agent_under_shell.live = true;
        let mut finished_direct_claude = term("t6", None, 6);
        finished_direct_claude.argv = vec!["claude".into(), "fix".into()];
        finished_direct_claude.live = false;
        let mut finished_custom_agent = term("t7", None, 7);
        finished_custom_agent.argv = vec!["prime-agent".into(), "integrate".into()];
        finished_custom_agent.reported = true;
        finished_custom_agent.live = false;

        let remote_agent = with_status(term("cage/t9", None, 8), "claude", "working", 50, 0);
        let remote_live_shell = term("vps/t1", None, 9);
        let mut remote_done_shell = term("vps/t3", None, 10);
        remote_done_shell.live = false;

        assert_eq!(machine_of("t1"), None);
        assert_eq!(machine_of("cage/t9"), Some("cage"));
        assert!(is_local("t1"));
        assert!(!is_local("cage/t9"));

        reg.replace(
            vec![
                plain_shell,
                sticky_idle_zsh,
                finished_zsh,
                known_fg,
                parent_shell,
                child_shell,
                child_agent_under_shell,
                finished_direct_claude,
                finished_custom_agent,
                remote_agent,
                remote_live_shell,
                remote_done_shell,
            ],
            1,
        );
        let forest = build(&reg, &opts(&SeenMap::new(), false));
        let addrs: Vec<&str> = forest.nodes.iter().map(|n| n.address.as_str()).collect();
        for hidden in ["t1", "t1b", "t1c", "t3", "t4", "vps/t1", "vps/t3"] {
            assert!(!addrs.contains(&hidden), "expected plain shell {hidden} to be hidden");
        }
        for shown in ["t2", "t5", "t6", "t7", "cage/t9"] {
            assert!(addrs.contains(&shown), "expected agent {shown} to be shown");
        }
        // 父级是被过滤的普通 shell（仍存在于注册表中）：提升为根且不标 missing_parent
        let t5_node = forest.nodes.iter().find(|n| n.address == "t5").unwrap();
        assert_eq!(t5_node.depth, 0);
        assert!(!t5_node.missing_parent);
    }

    #[test]
    fn promotes_missing_parent_and_breaks_cycles() {
        let mut reg = Registry::new();
        let orphan = with_status(term("t1", Some("gone"), 10), "claude", "working", 10, 0);
        let c1 = with_status(term("c1", Some("c3"), 20), "claude", "working", 20, 0);
        let c2 = with_status(term("c2", Some("c1"), 21), "claude", "working", 21, 0);
        let c3 = with_status(term("c3", Some("c2"), 22), "claude", "working", 22, 0);
        reg.replace(vec![orphan, c1, c2, c3], 1);

        let forest = build(&reg, &opts(&SeenMap::new(), false));
        assert_eq!(forest.nodes.len(), 4);
        let orphan_node = forest.nodes.iter().find(|n| n.address == "t1").unwrap();
        assert!(orphan_node.missing_parent);
        assert_eq!(orphan_node.depth, 0);
        // 环被确定性地在 c1 处断开，所有节点仍在树中
        assert_eq!(forest.roots.len(), 2);
        assert_eq!(root_address(&reg, "c3"), "c3"); // 防环不死循环
    }

    #[test]
    fn keeps_exited_parent_as_ghost_and_collapses_seen_leaves() {
        let mut reg = Registry::new();
        let mut parent = with_status(term("p", None, 100), "claude", "done", 200, 1);
        parent.live = false;
        let child_live = with_status(term("k1", Some("p"), 110), "codex", "working", 210, 0);
        let child_seen = with_status(term("k2", Some("p"), 120), "codex", "done", 220, 2);
        let standalone_seen = with_status(term("s1", None, 130), "claude", "done", 230, 3);
        let standalone_restarted = with_status(term("s2", None, 140), "claude", "done", 240, 4);
        // 地址相同但 created_ms 不同，不应视为已看过
        let reset_term = with_status(term("r1", None, 999), "claude", "done", 250, 1);

        let mut seen = SeenMap::new();
        seen.insert(("p".into(), 100), 1);
        seen.insert(("k2".into(), 120), 2);
        seen.insert(("s1".into(), 130), 3);
        seen.insert(("s2".into(), 140), 3); // turn 已增加
        seen.insert(("r1".into(), 100), 1); // 旧的 created_ms

        reg.replace(
            vec![
                parent,
                child_live,
                child_seen,
                standalone_seen,
                standalone_restarted,
                reset_term,
            ],
            1,
        );
        let forest = build(&reg, &opts(&seen, false));
        let addrs: Vec<&str> = forest.nodes.iter().map(|n| n.address.as_str()).collect();
        assert!(addrs.contains(&"p"));
        let p_node = forest.nodes.iter().find(|n| n.address == "p").unwrap();
        assert!(p_node.ghost);
        assert!(addrs.contains(&"k1"));
        assert!(!addrs.contains(&"k2"));
        assert!(!addrs.contains(&"s1"));
        assert!(addrs.contains(&"s2"));
        assert!(addrs.contains(&"r1"));
        assert_eq!(forest.hidden_seen, 2);

        // 展开已看过后全部回来
        let expanded = build(&reg, &opts(&seen, true));
        assert_eq!(expanded.hidden_seen, 0);
        assert_eq!(expanded.nodes.len(), 6);
    }

    #[test]
    fn sorts_roots_by_status_desc_and_children_by_created_asc() {
        let mut reg = Registry::new();
        let r1 = with_status(term("r1", None, 10), "claude", "working", 100, 0);
        let r2 = with_status(term("r2", None, 20), "claude", "working", 300, 0);
        let c_late = with_status(term("c2", Some("r2"), 50), "codex", "working", 400, 0);
        let c_early = with_status(term("c1", Some("r2"), 30), "codex", "working", 50, 0);
        reg.replace(vec![r1, r2, c_late, c_early], 1);

        let forest = build(&reg, &opts(&SeenMap::new(), false));
        assert_eq!(forest.nodes[forest.roots[0]].address, "r2");
        assert_eq!(forest.nodes[forest.roots[1]].address, "r1");
        let r2_node = &forest.nodes[forest.roots[0]];
        assert_eq!(forest.nodes[r2_node.children[0]].address, "c1");
        assert_eq!(forest.nodes[r2_node.children[1]].address, "c2");
    }

    #[test]
    fn created_order_keeps_roots_in_place_when_status_changes() {
        let seen = SeenMap::new();
        let mut o = opts(&seen, false);
        o.order = RootOrder::Created;
        let order = |old_status: u64| {
            let mut reg = Registry::new();
            let old = with_status(term("old", None, 10), "claude", "working", old_status, 0);
            let new = with_status(term("new", None, 20), "claude", "working", 100, 0);
            reg.replace(vec![old, new], 1);
            let forest = build(&reg, &o);
            forest
                .roots
                .iter()
                .map(|&i| forest.nodes[i].address.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(order(50), ["new", "old"]);
        assert_eq!(order(900), ["new", "old"]);
    }
}
