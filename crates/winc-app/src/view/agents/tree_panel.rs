//! Agent 终端右侧的派发树面板与收起后的重开按钮。

use cpui_render::{Font, Frame, Rect};
use winc_agent::TreeOptions;
use winc_i18n::t;
use winc_layout::agents::tree_panel as panel_layout;

use super::node::{NodeStyle, draw_link, draw_node_card};
use super::{AgentColors, now_ms};
use crate::app::agents::AgentTarget;
use crate::app::{App, Hover};

/// 在编辑区右侧绘制当前 agent 所在整棵派发树的侧面板；返回左侧终端应使用的区域。
pub(in crate::view) fn draw_dispatch_panel(
    app: &mut App,
    frame: &mut Frame<'_>,
    editor: Rect,
    current_address: &str,
) -> Rect {
    let p = app.palette.clone();
    let colors = AgentColors::of(&p);
    let hub = app.agents_hub();
    let hub = hub.borrow();
    let reg = hub.registry();
    let root = winc_agent::tree::root_address(reg, current_address);
    let seen = winc_agent::SeenMap::new();
    let opts = TreeOptions {
        show_seen: true,
        open_address: Some(current_address),
        seen: &seen,
    };
    let members = reg
        .iter()
        .filter(|t| winc_agent::tree::root_address(reg, &t.address) == root);
    let forest = winc_agent::tree::build_subset(members, reg, &opts);

    let (term_rect, layout) = panel_layout(editor, app.agents.panel_width, &forest, app.agents.panel_scroll);
    app.agents.panel_area = layout.chrome.body;
    app.agents.panel_content_h = layout.content_h;

    // 分隔条（悬停或拖动时高亮）。
    let div_active = app.agents.panel_resizing.is_some()
        || app.pointer.hover == Hover::AgentPanelDivider;
    frame.rect_clipped(
        Rect::new(
            layout.chrome.divider.x + (layout.chrome.divider.w / 2.0).floor(),
            layout.chrome.divider.y,
            1.0,
            layout.chrome.divider.h,
        ),
        0.0,
        if div_active { colors.accent } else { colors.border },
        editor,
    );
    app.hits
        .agents
        .push((layout.chrome.divider, AgentTarget::PanelDivider));

    // 面板底色和顶栏。
    let chrome = layout.chrome;
    frame.surface(chrome.panel, colors.bg);
    frame.rect_clipped(
        Rect::new(chrome.header.x, chrome.header.bottom() - 1.0, chrome.header.w, 1.0),
        0.0,
        colors.border,
        chrome.panel,
    );
    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    let title = format!("{}  {}", t!("agents-dispatch-tree"), forest.nodes.len());
    frame.text(
        ui_font,
        (chrome.header.x + 14.0, chrome.header.y + 15.0 + app.metrics.ui.ascent * 0.7),
        &title,
        colors.text,
        chrome.header,
    );

    let close_hovered = app.pointer.hover == Hover::Agent(AgentTarget::PanelClose.key());
    if close_hovered {
        frame.rect_clipped(chrome.close, 6.0, colors.hover, chrome.header);
    }
    let cc = (chrome.close.x + chrome.close.w / 2.0, chrome.close.y + chrome.close.h / 2.0);
    crate::icons::close(frame, cc, 8.0, colors.muted, chrome.header);
    app.hits.agents.push((chrome.close, AgentTarget::PanelClose));

    // 节点与连线。
    let now = now_ms();
    let scale = app.metrics.scale;
    let hover = app.pointer.hover;
    for link in &layout.links {
        let child = &forest.nodes[link.child_index];
        let color = reg
            .get(&child.address)
            .map_or(colors.wire, |t| match t.state() {
                winc_agent::State::Working => colors.accent,
                winc_agent::State::Blocked(_) => colors.warn,
                winc_agent::State::Error => colors.err,
                _ => colors.wire,
            });
        draw_link(frame, link, color, chrome.body);
    }
    for &(idx, rect) in &layout.rows {
        let node = &forest.nodes[idx];
        let Some(term) = reg.get(&node.address) else {
            continue;
        };
        let target = AgentTarget::HopNode(node.address.clone());
        let style = NodeStyle {
            compact: true,
            hovered: hover == Hover::Agent(target.key()),
            focused: false,
            selected: node.address == current_address,
            dimmed: false,
            show_elapsed: false,
            scale,
        };
        draw_node_card(app, frame, colors, rect, node, term, now, style, None, chrome.body);
        let visible = rect.intersect(chrome.body);
        if visible.w > 0.0 && visible.h > 0.0 {
            app.hits.agents.push((visible, target));
        }
    }

    if forest.nodes.len() <= 1 {
        let y = chrome.body.y + layout.content_h + 10.0 - app.agents.panel_scroll;
        frame.text(
            small_font,
            (chrome.body.x + 14.0, y + super::small_ascent(app)),
            t!("agents-dispatch-empty"),
            colors.soft,
            chrome.body,
        );
    }

    term_rect
}

/// 派发树面板收起时，保留的占位函数（重开按钮已移入终端顶部信息栏）。
#[allow(dead_code, reason = "终端信息栏接管派发树切换按钮")]
pub(in crate::view) fn draw_reopen_button(_app: &mut App, _frame: &mut Frame<'_>, _area: Rect) {}
