//! 侧栏 Agent 列表：把派发树压平成一行一行，决定行高、缩进和折叠。纯函数，不碰界面状态。

use std::collections::{HashMap, HashSet};

use winc_agent::{Forest, SeenKey};

/// 分组标题的高度（逻辑像素）。
pub const GROUP_H: f32 = 28.0;
/// 主任务显示两行时的高度（逻辑像素）。
pub const ROOT_TALL_H: f32 = 48.0;
/// 主任务只有一行时的高度（逻辑像素）。
pub const ROOT_H: f32 = 32.0;
/// 子 agent 的行高（逻辑像素）。
pub const CHILD_H: f32 = 30.0;
/// 「已退出 N」折叠行的高度（逻辑像素）。
pub const FOLD_H: f32 = 28.0;
/// 相邻两行的间距（逻辑像素）。
pub const ROW_GAP: f32 = 0.0;
/// 相邻两棵主任务树之间的间距（逻辑像素）。
pub const TREE_GAP: f32 = 3.0;
/// 展开的主任务树底部的内边距（逻辑像素）。
pub const TREE_PAD_BOTTOM: f32 = 3.0;
/// 每一级子 agent 的缩进（逻辑像素）。
pub const INDENT: f32 = 20.0;
/// 最多缩进几级；更深的与这一级对齐，名称才有地方显示。
pub const MAX_INDENT: u16 = 3;

/// 一个 agent 在列表中的轻重：决定行高、标记和要不要自动展开。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Weight {
    /// 等用户处理（含出错）。
    Need,
    /// 正在运行。
    Running,
    /// 已完成、还没看过。
    Fresh,
    /// 空闲、已看过，或没有记录的已结束父级。
    #[default]
    Quiet,
    /// 已退出。
    Exited,
}

impl Weight {
    /// 主任务这一行是否需要第二行说明。
    #[must_use]
    pub fn tall(self) -> bool {
        matches!(self, Self::Need | Self::Running | Self::Fresh)
    }
}

/// 压平时需要知道的一个 agent 的信息。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Facts {
    /// 轻重。
    pub weight: Weight,
    /// 创建时间；与地址一起构成折叠记录的键。
    pub created_ms: u64,
}

/// 压平时用到的界面状态。
pub struct FoldState<'a> {
    /// 手动折叠（`true`）或展开（`false`）过的任务。
    pub fold: &'a HashMap<SeenKey, bool>,
    /// 当前打开的 agent；它的上级始终展开。
    pub open: Option<&'a str>,
    /// 「已退出 N」是否展开。
    pub exited_open: bool,
    /// 鼠标还在列表里时保持两行高的主任务，点开后列表不跳动。
    pub held: &'a HashSet<SeenKey>,
}

/// 一行的内容。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    /// 一个 agent。
    Agent {
        /// 在 [`Forest::nodes`] 中的下标。
        node: usize,
        /// 是否显示两行。
        tall: bool,
        /// 全部子孙的数量。
        descendants: usize,
        /// 子孙中等用户处理的数量。
        needs: usize,
        /// 是否收起；没有子 agent 时为 `None`。
        folded: Option<bool>,
    },
    /// 「已退出 N」。
    ExitedFold {
        /// 收在里面的 agent 数量。
        count: usize,
        /// 是否展开。
        open: bool,
    },
}

/// 压平后的一行；`y` 从这一组的顶端算起。
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// 内容。
    pub kind: RowKind,
    /// 缩进级数，不超过 [`MAX_INDENT`]。
    pub indent: u16,
    /// 上沿（逻辑像素）。
    pub y: f32,
    /// 高度（逻辑像素）。
    pub h: f32,
}

/// 返回一组行的总高度（逻辑像素）。
#[must_use]
pub fn rows_height(rows: &[Row]) -> f32 {
    rows.last().map_or(0.0, |r| r.y + r.h + TREE_GAP)
}

/// 返回每个展开的主任务树（有子 agent）的 `(top, bottom)` 范围，供绘制柔和的分组底色。
#[must_use]
pub fn expanded_groups(rows: &[Row]) -> Vec<(f32, f32)> {
    let mut groups = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        if rows[i].indent == 0
            && matches!(
                rows[i].kind,
                RowKind::Agent {
                    folded: Some(false),
                    ..
                }
            )
        {
            let top = rows[i].y;
            let mut end = i;
            let mut j = i + 1;
            while j < rows.len() && rows[j].indent > 0 {
                end = j;
                j += 1;
            }
            if end > i {
                groups.push((top, rows[end].y + rows[end].h + TREE_PAD_BOTTOM));
            }
            i = j;
        } else {
            i += 1;
        }
    }
    groups
}

/// 把派发树压平成要显示的行。
///
/// - 只有子孙里有等用户处理的任务才自动展开；手动折叠过的按手动的；当前打开的 agent 的上级始终
///   展开。
/// - 已退出且没有子 agent 的主任务收进末尾的「已退出 N」。
#[must_use]
pub fn flatten(forest: &Forest, facts: impl Fn(&str) -> Facts, state: &FoldState<'_>) -> Vec<Row> {
    let info: Vec<Facts> = (forest.nodes.iter()).map(|n| facts(&n.address)).collect();
    let mut stats = vec![Stats::default(); forest.nodes.len()];
    for &root in &forest.roots {
        measure(forest, &info, state.open, root, &mut stats);
    }
    let mut out = Rows::default();
    let mut exited = Vec::new();
    for &root in &forest.roots {
        let gone = info[root].weight == Weight::Exited && forest.nodes[root].children.is_empty();
        if gone {
            exited.push(root);
        } else {
            push_node(forest, &info, &stats, state, root, 0, &mut out);
        }
    }
    if !exited.is_empty() {
        let open = state.exited_open;
        let count = exited.len();
        out.push(RowKind::ExitedFold { count, open }, 0, FOLD_H);
        if open {
            for root in exited {
                push_node(forest, &info, &stats, state, root, 0, &mut out);
            }
        }
    }
    out.rows
}

/// 一棵子树的统计。
#[derive(Debug, Clone, Copy, Default)]
struct Stats {
    descendants: usize,
    needs: usize,
    /// 子孙里有当前打开的 agent（不含自己）。
    holds_open: bool,
}

fn measure(forest: &Forest, info: &[Facts], open: Option<&str>, at: usize, out: &mut [Stats]) {
    let mut total = Stats::default();
    for &child in &forest.nodes[at].children {
        measure(forest, info, open, child, out);
        let below = out[child];
        total.descendants += 1 + below.descendants;
        total.needs += below.needs + usize::from(info[child].weight == Weight::Need);
        total.holds_open |=
            below.holds_open || open == Some(forest.nodes[child].address.as_str());
    }
    out[at] = total;
}

#[derive(Default)]
struct Rows {
    rows: Vec<Row>,
    y: f32,
}

impl Rows {
    fn push(&mut self, kind: RowKind, indent: u16, h: f32) {
        self.rows.push(Row {
            kind,
            indent,
            y: self.y,
            h,
        });
        self.y += h + ROW_GAP;
    }
}

fn push_node(
    forest: &Forest,
    info: &[Facts],
    stats: &[Stats],
    state: &FoldState<'_>,
    at: usize,
    depth: u16,
    out: &mut Rows,
) {
    let node = &forest.nodes[at];
    let key = (node.address.clone(), info[at].created_ms);
    let folded = (!node.children.is_empty()).then(|| {
        if stats[at].holds_open {
            return false;
        }
        (state.fold.get(&key).copied()).unwrap_or(stats[at].needs == 0)
    });
    let tall = info[at].weight == Weight::Need
        || (depth == 0 && (info[at].weight.tall() || state.held.contains(&key)));
    let h = match (depth, tall) {
        (_, true) => ROOT_TALL_H,
        (0, false) => ROOT_H,
        _ => CHILD_H,
    };
    let kind = RowKind::Agent {
        node: at,
        tall,
        descendants: stats[at].descendants,
        needs: stats[at].needs,
        folded,
    };
    out.push(kind, depth.min(MAX_INDENT), h);
    if folded == Some(false) {
        for &child in &node.children {
            push_node(forest, info, stats, state, child, depth + 1, out);
        }
        if depth == 0 {
            out.y += TREE_PAD_BOTTOM;
        }
    }
    if depth == 0 {
        out.y += TREE_GAP;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_agent::Node;

    /// 由 `(地址, 父级下标)` 建树；父级必须写在前面。
    fn forest(items: &[(&str, Option<usize>)]) -> Forest {
        let mut out = Forest::default();
        for (i, (address, parent)) in items.iter().enumerate() {
            let depth = parent.map_or(0, |p| out.nodes[p].depth + 1);
            out.nodes.push(Node {
                address: (*address).to_owned(),
                depth,
                children: Vec::new(),
                ghost: false,
                missing_parent: false,
            });
            match parent {
                Some(p) => out.nodes[*p].children.push(i),
                None => out.roots.push(i),
            }
        }
        out
    }

    fn names(forest: &Forest, rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| match &row.kind {
                RowKind::Agent { node, .. } => forest.nodes[*node].address.clone(),
                RowKind::ExitedFold { count, .. } => format!("exited {count}"),
            })
            .collect()
    }

    fn flat(
        tree: &Forest,
        weights: &[(&str, Weight)],
        fold: &[(&str, bool)],
        open: Option<&str>,
    ) -> Vec<Row> {
        let fold = (fold.iter())
            .map(|&(a, f)| ((a.to_owned(), 0), f))
            .collect();
        let state = FoldState {
            fold: &fold,
            open,
            exited_open: false,
            held: &HashSet::new(),
        };
        let facts = |a: &str| Facts {
            weight: (weights.iter())
                .find(|(n, _)| *n == a)
                .map_or(Weight::Quiet, |&(_, w)| w),
            created_ms: 0,
        };
        flatten(tree, facts, &state)
    }

    #[test]
    fn row_heights_follow_weight() {
        let tree = forest(&[("run", None), ("idle", None)]);
        let rows = flat(&tree, &[("run", Weight::Running)], &[], None);
        assert_eq!(rows[0].h, ROOT_TALL_H);
        assert_eq!(rows[1].h, ROOT_H);
        assert_eq!(rows[1].y, ROOT_TALL_H + ROW_GAP + TREE_GAP);
        assert_eq!(rows_height(&rows), rows[1].y + ROOT_H + TREE_GAP);
    }

    #[test]
    fn expanded_groups_cover_root_and_children() {
        let tree = forest(&[("a", None), ("a1", Some(0)), ("a2", Some(0)), ("b", None)]);
        let rows = flat(&tree, &[("a1", Weight::Need)], &[], None);
        let groups = expanded_groups(&rows);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, 0.0);
        assert_eq!(groups[0].1, rows[2].y + rows[2].h + TREE_PAD_BOTTOM);
        assert_eq!(rows[3].y, groups[0].1 + TREE_GAP);
    }

    #[test]
    fn only_waiting_descendants_expand_a_task() {
        let tree = forest(&[("a", None), ("a1", Some(0)), ("b", None), ("b1", Some(2))]);
        let rows = flat(&tree, &[("a1", Weight::Need), ("b1", Weight::Running)], &[], None);
        assert_eq!(names(&tree, &rows), ["a", "a1", "b"]);
        assert_eq!(rows[1].h, ROOT_TALL_H);
        assert!(matches!(rows[1].kind, RowKind::Agent { tall: true, .. }));
    }

    #[test]
    fn manual_fold_wins_except_above_the_open_agent() {
        let tree = forest(&[("a", None), ("a1", Some(0))]);
        let need = [("a1", Weight::Need)];
        let rows = flat(&tree, &need, &[("a", true)], None);
        assert_eq!(names(&tree, &rows), ["a"]);
        let rows = flat(&tree, &need, &[("a", true)], Some("a1"));
        assert_eq!(names(&tree, &rows), ["a", "a1"]);
        // 打开的是主任务自己：手动折叠仍然有效。
        let rows = flat(&tree, &need, &[("a", true)], Some("a"));
        assert_eq!(names(&tree, &rows), ["a"]);
    }

    #[test]
    fn deep_levels_stop_indenting() {
        let tree = forest(&[
            ("0", None),
            ("1", Some(0)),
            ("2", Some(1)),
            ("3", Some(2)),
            ("4", Some(3)),
        ]);
        let rows = flat(&tree, &[("4", Weight::Need)], &[], None);
        let indents: Vec<u16> = rows.iter().map(|r| r.indent).collect();
        assert_eq!(indents, [0, 1, 2, 3, 3]);
    }

    #[test]
    fn exited_roots_fold_unless_they_still_have_children() {
        let tree = forest(&[("gone", None), ("kept", None), ("child", Some(1))]);
        let rows = flat(
            &tree,
            &[("gone", Weight::Exited), ("kept", Weight::Exited)],
            &[],
            None,
        );
        assert_eq!(names(&tree, &rows), ["kept", "exited 1"]);
    }
}
