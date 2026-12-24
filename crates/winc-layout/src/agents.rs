//! Agent 侧栏列表、派发树面板与工作区栏的纯几何布局计算。

use cpui_render::Rect;
use winc_agent::Forest;

/// 左侧工作区栏固定宽度（逻辑像素）。
pub const RAIL_W: f32 = 64.0;

/// 侧栏 Agent 单行根项高度（逻辑像素）。
pub const SIDEBAR_ROW_H: f32 = 44.0;
/// 侧栏「所有工作区」分组标题高度（逻辑像素）。
pub const SIDEBAR_GROUP_H: f32 = 28.0;
/// 侧栏「已退出 N」折叠行高度（逻辑像素）。
pub const SIDEBAR_FOLD_H: f32 = 24.0;

/// 派发树右侧面板默认宽度（逻辑像素）。
pub const PANEL_DEFAULT_W: f32 = 236.0;
/// 派发树右侧面板最小宽度（逻辑像素）。
pub const PANEL_MIN_W: f32 = 180.0;
/// 派发树右侧面板最大宽度（逻辑像素）。
pub const PANEL_MAX_W: f32 = 420.0;
/// 编辑区宽度低于此值时自动收起派发树面板（逻辑像素）。
pub const PANEL_AUTO_COLLAPSE_W: f32 = 720.0;
/// 派发树面板顶栏高度（逻辑像素）。
pub const PANEL_HEADER_H: f32 = 36.0;
/// 派发树面板单行节点高度（逻辑像素）。
pub const PANEL_ROW_H: f32 = 26.0;
/// 派发树面板节点间距（逻辑像素）。
pub const PANEL_ROW_GAP: f32 = 2.0;
/// 派发树面板每层缩进宽度（逻辑像素）。
pub const PANEL_INDENT: f32 = 26.0;
/// 派发树面板内边距（逻辑像素）。
pub const PANEL_PAD: f32 = 6.0;
/// 派发树面板左侧可拖动分隔条宽度（逻辑像素）。
pub const PANEL_DIVIDER_W: f32 = 6.0;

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

/// 派发树右侧面板的骨架区域。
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
    let panel_w = width
        .clamp(PANEL_MIN_W, PANEL_MAX_W.min(max_allowed))
        .round();
    let term_w = (editor.w - panel_w - PANEL_DIVIDER_W).max(0.0);
    let term_rect = Rect::new(editor.x, editor.y, term_w, editor.h);
    let divider = Rect::new(term_rect.right(), editor.y, PANEL_DIVIDER_W, editor.h);
    let panel = Rect::new(divider.right(), editor.y, panel_w, editor.h);
    let header = Rect::new(panel.x, panel.y, panel.w, PANEL_HEADER_H.min(panel.h));
    let btn = 24.0;
    let close = Rect::new(
        header.right() - 6.0 - btn,
        header.y + (header.h - btn) / 2.0,
        btn,
        btn,
    );
    let body = Rect::new(
        panel.x,
        header.bottom(),
        panel.w,
        (panel.h - header.h).max(0.0),
    );

    let mut rows = Vec::with_capacity(forest.nodes.len());
    let mut links = Vec::new();
    let mut y = 2.0;
    for &root_idx in &forest.roots {
        place_panel_node(
            forest,
            root_idx,
            0,
            body,
            scroll,
            &mut y,
            &mut rows,
            &mut links,
        );
    }
    let content_h = if forest.roots.is_empty() {
        0.0
    } else {
        y + 10.0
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
    rows.push((idx, rect));
    *cursor_y += PANEL_ROW_H + PANEL_ROW_GAP;

    let node = &forest.nodes[idx];
    // 竖线对齐父节点 14px 图标中心：行内左内边距 7px + 图标半径 7px = 14px。
    let trunk_x = x + 14.0;
    for (ci, &child_idx) in node.children.iter().enumerate() {
        let child_top = body.y + *cursor_y - scroll;
        let child_x = body.x + PANEL_PAD + (depth + 1) as f32 * PANEL_INDENT;
        let child_mid_y = child_top + PANEL_ROW_H / 2.0;
        links.push(Link {
            from: (trunk_x, rect.bottom()),
            to: (child_x - 1.0, child_mid_y),
            corner_x: trunk_x,
            first_child: ci == 0,
            child_index: child_idx,
        });
        place_panel_node(
            forest,
            child_idx,
            depth + 1,
            body,
            scroll,
            cursor_y,
            rows,
            links,
        );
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
    fn tree_panel_splits_editor_and_clamps_width() {
        let forest = sample_forest();
        let editor = Rect::new(0.0, 0.0, 1000.0, 600.0);
        let (term, panel) = tree_panel(editor, PANEL_DEFAULT_W, &forest, 0.0);
        assert_eq!(panel.chrome.panel.w, PANEL_DEFAULT_W);
        assert_eq!(term.w + PANEL_DIVIDER_W + panel.chrome.panel.w, editor.w);
        assert_eq!(panel.chrome.header.h, PANEL_HEADER_H);
        assert_eq!(panel.rows.len(), 4);
        assert_eq!(panel.rows[0].1.h, PANEL_ROW_H);
        assert!(panel.rows[1].1.x > panel.rows[0].1.x);
        assert_eq!(panel.links.len(), 3);

        let (_, clamped_low) = tree_panel(editor, 50.0, &forest, 0.0);
        assert_eq!(clamped_low.chrome.panel.w, PANEL_MIN_W);

        let (_, clamped_high) = tree_panel(editor, 999.0, &forest, 0.0);
        assert_eq!(clamped_high.chrome.panel.w, PANEL_MAX_W);
    }
}
