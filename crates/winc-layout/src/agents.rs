//! Agent 看板、派发树面板与工作区栏的纯几何布局计算。

use cpui_render::Rect;
use winc_agent::Forest;

/// 看板与派发树面板顶栏高度（逻辑像素）。
pub const BOARD_HEADER_H: f32 = 46.0;
/// 看板外边距（逻辑像素）。
pub const BOARD_PAD: f32 = 20.0;
/// 单工作区看板节点宽度（逻辑像素）。
pub const NODE_W: f32 = 344.0;
/// 单工作区看板节点高度（逻辑像素）。
pub const NODE_H: f32 = 66.0;
/// 单工作区看板同级节点垂直间距（逻辑像素）。
pub const NODE_GAP_Y: f32 = 12.0;
/// 单工作区看板父子水平间距（逻辑像素）。
pub const NODE_GAP_X: f32 = 40.0;
/// 单工作区看板不同树之间的垂直间距（逻辑像素）。
pub const TREE_GAP_Y: f32 = 22.0;

/// 总览紧凑模式节点宽度（逻辑像素）。
pub const COMPACT_NODE_W: f32 = 292.0;
/// 总览紧凑模式节点高度（逻辑像素）。
pub const COMPACT_NODE_H: f32 = 46.0;
/// 总览紧凑模式节点垂直间距（逻辑像素）。
pub const COMPACT_GAP_Y: f32 = 8.0;
/// 总览紧凑模式父子水平间距（逻辑像素）。
pub const COMPACT_GAP_X: f32 = 40.0;
/// 总览中左侧工作区名称列宽度（逻辑像素）。
pub const LANE_LABEL_W: f32 = 168.0;

/// 派发树右侧面板默认宽度（逻辑像素）。
pub const PANEL_DEFAULT_W: f32 = 280.0;
/// 派发树右侧面板最小宽度（逻辑像素）。
pub const PANEL_MIN_W: f32 = 200.0;
/// 派发树右侧面板最大宽度（逻辑像素）。
pub const PANEL_MAX_W: f32 = 480.0;
/// 编辑区宽度低于此值时自动收起派发树面板（逻辑像素）。
pub const PANEL_AUTO_COLLAPSE_W: f32 = 720.0;
/// 派发树面板单行节点高度（逻辑像素）。
pub const PANEL_ROW_H: f32 = 54.0;
/// 派发树面板每层缩进宽度（逻辑像素）。
pub const PANEL_INDENT: f32 = 22.0;
/// 派发树面板节点间距（逻辑像素）。
pub const PANEL_ROW_GAP: f32 = 4.0;
/// 派发树面板左侧可拖动分隔条宽度（逻辑像素）。
pub const PANEL_DIVIDER_W: f32 = 6.0;
/// 派发树面板内边距（逻辑像素）。
pub const PANEL_PAD: f32 = 10.0;

/// 左侧工作区栏固定宽度（逻辑像素）。
pub const RAIL_W: f32 = 44.0;
/// Agent 终端顶部信息栏高度（逻辑像素）。
pub const TERM_HEADER_H: f32 = 42.0;

/// 一条从父节点连向子节点的折线几何。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Link {
    /// 父节点一侧的起点。
    pub from: (f32, f32),
    /// 子节点一侧的终点。
    pub to: (f32, f32),
    /// 竖直干线的横坐标。
    pub corner_x: f32,
    /// 是否为第一个子节点。
    pub first_child: bool,
    /// 子节点在 `Forest::nodes` 中的下标。
    pub child_index: usize,
}

/// 看板布局结果。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BoardLayout {
    /// `(Forest::nodes 中的下标, 节点屏幕矩形)`。
    pub nodes: Vec<(usize, Rect)>,
    /// 节点之间的连线。
    pub links: Vec<Link>,
    /// 未滚动时的内容总宽高 `(w, h)`。
    pub content: (f32, f32),
}

/// 派发树右侧面板的布局结果。
#[derive(Debug, Clone, Copy, Default)]
pub struct PanelChrome {
    /// 面板外框矩形。
    pub panel: Rect,
    /// 面板顶栏矩形。
    pub header: Rect,
    /// 关闭按钮矩形。
    pub close: Rect,
    /// 左侧拖动分隔条矩形。
    pub divider: Rect,
    /// 列表主体裁剪区域。
    pub body: Rect,
}

/// 派发树面板完整布局结果。
#[derive(Debug, Clone, Default)]
pub struct TreePanelLayout {
    /// 面板骨架区域。
    pub chrome: PanelChrome,
    /// `(Forest::nodes 中的下标, 行矩形)`。
    pub rows: Vec<(usize, Rect)>,
    /// 父子连线。
    pub links: Vec<Link>,
    /// 列表内容总高度。
    pub content_h: f32,
}

/// 计算单工作区或紧凑模式的看板节点位置和连线。
#[must_use]
pub fn board(area: Rect, forest: &Forest, scroll: (f32, f32), compact: bool) -> BoardLayout {
    let (node_w, node_h, gap_x, gap_y, tree_gap, pad) = if compact {
        (
            COMPACT_NODE_W,
            COMPACT_NODE_H,
            COMPACT_GAP_X,
            COMPACT_GAP_Y,
            COMPACT_GAP_Y,
            0.0,
        )
    } else {
        (
            NODE_W,
            NODE_H,
            NODE_GAP_X,
            NODE_GAP_Y,
            TREE_GAP_Y,
            BOARD_PAD,
        )
    };

    let grid_gap_x = if compact { 10.0 } else { 14.0 };
    let avail_w = (area.w - pad * 2.0).max(node_w);
    let cols = ((avail_w + grid_gap_x) / (node_w + grid_gap_x))
        .floor()
        .max(1.0) as usize;

    let mut nodes = Vec::with_capacity(forest.nodes.len());
    let mut links = Vec::new();
    let mut cursor_y = pad;
    let mut max_right: f32 = pad;

    let mut i = 0;
    while i < forest.roots.len() {
        if i > 0 {
            cursor_y += tree_gap;
        }
        let root_idx = forest.roots[i];
        if forest.nodes[root_idx].children.is_empty() {
            // 连续的孤立叶子根节点按可用宽度折行排成多列网格，避免堆成一竖列。
            let mut j = i + 1;
            while j < forest.roots.len() && forest.nodes[forest.roots[j]].children.is_empty() {
                j += 1;
            }
            let leaves = &forest.roots[i..j];
            for (k, &leaf_idx) in leaves.iter().enumerate() {
                let col = k % cols;
                let row = k / cols;
                let x = pad + col as f32 * (node_w + grid_gap_x);
                let y = cursor_y + row as f32 * (node_h + gap_y);
                let rect = Rect::new(x, y, node_w, node_h);
                max_right = max_right.max(rect.right());
                nodes.push((leaf_idx, rect));
            }
            let rows = leaves.len().div_ceil(cols);
            cursor_y += rows as f32 * node_h + rows.saturating_sub(1) as f32 * gap_y;
            i = j;
        } else {
            let end_y = place_tree(
                forest,
                root_idx,
                0,
                cursor_y,
                (node_w, node_h, gap_x, gap_y, pad),
                &mut nodes,
                &mut links,
                &mut max_right,
            );
            cursor_y = end_y;
            i += 1;
        }
    }

    let content_w = if forest.roots.is_empty() {
        0.0
    } else {
        max_right + pad
    };
    let content_h = if forest.roots.is_empty() {
        0.0
    } else {
        cursor_y + pad
    };

    let ox = area.x - scroll.0;
    let oy = area.y - scroll.1;
    for (_, rect) in &mut nodes {
        rect.x += ox;
        rect.y += oy;
    }
    for link in &mut links {
        link.from.0 += ox;
        link.from.1 += oy;
        link.to.0 += ox;
        link.to.1 += oy;
        link.corner_x += ox;
    }

    BoardLayout {
        nodes,
        links,
        content: (content_w, content_h),
    }
}

#[allow(clippy::too_many_arguments)]
fn place_tree(
    forest: &Forest,
    idx: usize,
    depth: usize,
    top_y: f32,
    metrics: (f32, f32, f32, f32, f32),
    out_nodes: &mut Vec<(usize, Rect)>,
    out_links: &mut Vec<Link>,
    max_right: &mut f32,
) -> f32 {
    let (node_w, node_h, gap_x, gap_y, pad) = metrics;
    let node = &forest.nodes[idx];
    let x = pad + depth as f32 * (node_w + gap_x);
    let y = top_y;
    let rect = Rect::new(x, y, node_w, node_h);
    *max_right = max_right.max(rect.right());
    out_nodes.push((idx, rect));

    if node.children.is_empty() {
        return y + node_h;
    }

    let mut child_y = top_y;
    let mut bottom = y + node_h;
    for (ci, &child_idx) in node.children.iter().enumerate() {
        if ci > 0 {
            child_y += gap_y;
        }
        let child_rect = Rect::new(pad + (depth + 1) as f32 * (node_w + gap_x), child_y, node_w, node_h);
        out_links.push(Link {
            from: (rect.right(), rect.y + node_h / 2.0),
            to: (child_rect.x, child_rect.y + node_h / 2.0),
            corner_x: rect.right() + gap_x / 2.0,
            first_child: ci == 0,
            child_index: child_idx,
        });
        let end_y = place_tree(
            forest,
            child_idx,
            depth + 1,
            child_y,
            metrics,
            out_nodes,
            out_links,
            max_right,
        );
        bottom = bottom.max(end_y);
        child_y = end_y;
    }
    bottom
}

/// 将编辑区 `editor` 切出右侧派发树面板，返回 `(终端剩余区域, 面板布局)`。
#[must_use]
pub fn tree_panel(
    editor: Rect,
    width: f32,
    forest: &Forest,
    scroll: f32,
) -> (Rect, TreePanelLayout) {
    let min_terminal_w = 320.0;
    let max_allowed = (editor.w - min_terminal_w - PANEL_DIVIDER_W).max(PANEL_MIN_W);
    let panel_w = width.clamp(PANEL_MIN_W, PANEL_MAX_W.min(max_allowed)).round();
    let term_w = (editor.w - panel_w - PANEL_DIVIDER_W).max(0.0);
    let term_rect = Rect::new(editor.x, editor.y, term_w, editor.h);
    let divider = Rect::new(term_rect.right(), editor.y, PANEL_DIVIDER_W, editor.h);
    let panel = Rect::new(divider.right(), editor.y, panel_w, editor.h);
    let header = Rect::new(panel.x, panel.y, panel.w, BOARD_HEADER_H.min(panel.h));
    let btn = 26.0;
    let close = Rect::new(
        header.right() - 8.0 - btn,
        header.y + (header.h - btn) / 2.0,
        btn,
        btn,
    );
    let body = Rect::new(panel.x, header.bottom(), panel.w, (panel.h - header.h).max(0.0));

    let mut rows = Vec::with_capacity(forest.nodes.len());
    let mut links = Vec::new();
    let mut y = PANEL_PAD;
    for &root_idx in &forest.roots {
        place_panel_node(forest, root_idx, 0, body, scroll, &mut y, &mut rows, &mut links);
    }
    let content_h = if forest.roots.is_empty() {
        0.0
    } else {
        y + PANEL_PAD
    };

    (
        term_rect,
        TreePanelLayout {
            chrome: PanelChrome {
                panel,
                header,
                close,
                divider,
                body,
            },
            rows,
            links,
            content_h,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn place_panel_node(
    forest: &Forest,
    idx: usize,
    depth: usize,
    body: Rect,
    scroll: f32,
    cursor_y: &mut f32,
    rows: &mut Vec<(usize, Rect)>,
    links: &mut Vec<Link>,
) {
    let indent = depth as f32 * PANEL_INDENT;
    let x = body.x + PANEL_PAD + indent;
    let w = (body.w - PANEL_PAD * 2.0 - indent).max(60.0);
    let rect = Rect::new(x, body.y + *cursor_y - scroll, w, PANEL_ROW_H);
    let row_mid_y = rect.y + PANEL_ROW_H / 2.0;
    rows.push((idx, rect));
    *cursor_y += PANEL_ROW_H + PANEL_ROW_GAP;

    let node = &forest.nodes[idx];
    let trunk_x = x + PANEL_INDENT / 2.0;
    for (ci, &child_idx) in node.children.iter().enumerate() {
        let child_top = body.y + *cursor_y - scroll;
        let child_x = body.x + PANEL_PAD + (depth + 1) as f32 * PANEL_INDENT;
        let child_mid_y = child_top + PANEL_ROW_H / 2.0;
        links.push(Link {
            from: (trunk_x, row_mid_y + PANEL_ROW_H / 2.0),
            to: (child_x, child_mid_y),
            corner_x: trunk_x,
            first_child: ci == 0,
            child_index: child_idx,
        });
        place_panel_node(forest, child_idx, depth + 1, body, scroll, cursor_y, rows, links);
    }
}

/// 窗口最左侧工作区栏的矩形。
#[must_use]
pub fn rail(window: Rect) -> Rect {
    Rect::new(window.x, window.y, RAIL_W, window.h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_agent::Node;

    fn sample_forest() -> Forest {
        // root (0) -> [c1 (1), c2 (2)] where c1 -> [g1 (3)]
        Forest {
            nodes: vec![
                Node {
                    address: "r".into(),
                    depth: 0,
                    children: vec![1, 2],
                    ghost: false,
                    missing_parent: false,
                },
                Node {
                    address: "c1".into(),
                    depth: 1,
                    children: vec![3],
                    ghost: false,
                    missing_parent: false,
                },
                Node {
                    address: "c2".into(),
                    depth: 1,
                    children: vec![],
                    ghost: false,
                    missing_parent: false,
                },
                Node {
                    address: "g1".into(),
                    depth: 2,
                    children: vec![],
                    ghost: false,
                    missing_parent: false,
                },
            ],
            roots: vec![0],
            hidden_seen: 0,
        }
    }

    #[test]
    fn board_aligns_parent_with_first_child_and_applies_scroll() {
        let forest = sample_forest();
        let area = Rect::new(100.0, 50.0, 900.0, 600.0);
        let lay = board(area, &forest, (10.0, 20.0), false);
        assert_eq!(lay.nodes.len(), 4);
        assert_eq!(lay.links.len(), 3);

        let rect_of = |idx| lay.nodes.iter().find(|(i, _)| *i == idx).unwrap().1;
        let r = rect_of(0);
        let c1 = rect_of(1);
        let c2 = rect_of(2);
        let g1 = rect_of(3);

        assert_eq!(r.y, c1.y);
        assert_eq!(c1.y, g1.y);
        assert!(c2.y > c1.bottom());
        assert_eq!(r.w, NODE_W);
        assert_eq!(r.h, NODE_H);
        assert_eq!(r.x, area.x + BOARD_PAD - 10.0);
        assert_eq!(r.y, area.y + BOARD_PAD - 20.0);
        assert!(lay.content.0 > NODE_W * 3.0);
    }

    #[test]
    fn tree_panel_splits_editor_and_clamps_width() {
        let forest = sample_forest();
        let editor = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let (term, panel) = tree_panel(editor, 280.0, &forest, 0.0);
        assert_eq!(panel.chrome.panel.w, 280.0);
        assert_eq!(term.w + PANEL_DIVIDER_W + panel.chrome.panel.w, editor.w);
        assert_eq!(panel.rows.len(), 4);
        assert!(panel.rows[1].1.x > panel.rows[0].1.x);

        let (_, clamped_low) = tree_panel(editor, 50.0, &forest, 0.0);
        assert_eq!(clamped_low.chrome.panel.w, PANEL_MIN_W);

        let (_, clamped_high) = tree_panel(editor, 999.0, &forest, 0.0);
        assert_eq!(clamped_high.chrome.panel.w, PANEL_MAX_W);
    }

    #[test]
    fn board_wraps_consecutive_leaf_roots_into_grid_and_keeps_trees_full_width() {
        let mk_node = |addr: &str, children: Vec<usize>| Node {
            address: addr.into(),
            depth: 0,
            children,
            ghost: false,
            missing_parent: false,
        };
        let forest = Forest {
            nodes: vec![
                mk_node("l0", vec![]),
                mk_node("l1", vec![]),
                mk_node("l2", vec![]),
                mk_node("l3", vec![]),
                mk_node("l4", vec![]),
                mk_node("t_root", vec![6]),
                Node {
                    address: "t_child".into(),
                    depth: 1,
                    children: vec![],
                    ghost: false,
                    missing_parent: false,
                },
                mk_node("l5", vec![]),
            ],
            roots: vec![0, 1, 2, 3, 4, 5, 7],
            hidden_seen: 0,
        };
        // 宽度 900 可容纳 3 列紧凑卡片（292*3 + 10*2 = 896）。
        let area = Rect::new(100.0, 50.0, 900.0, 600.0);
        let lay = board(area, &forest, (0.0, 0.0), true);
        let rect_of = |idx| lay.nodes.iter().find(|(i, _)| *i == idx).unwrap().1;

        let (l0, l1, l2, l3, l4) = (rect_of(0), rect_of(1), rect_of(2), rect_of(3), rect_of(4));
        assert_eq!(l0.y, l1.y);
        assert_eq!(l1.y, l2.y);
        assert!(l1.x > l0.right() && l2.x > l1.right());
        assert_eq!(l3.y, l4.y);
        assert!(l3.y > l0.bottom());
        assert_eq!(l3.x, l0.x);

        // 带子节点的树保持从左到右展开。
        let (tr, tc, l5) = (rect_of(5), rect_of(6), rect_of(7));
        assert!(tr.y > l3.bottom());
        assert_eq!(tr.y, tc.y);
        assert!(tc.x > tr.right());
        assert_eq!(lay.links.len(), 1);
        assert!(l5.y > tr.bottom());
    }
}
