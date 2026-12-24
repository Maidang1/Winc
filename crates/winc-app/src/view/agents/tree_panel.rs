//! Agent 终端右侧的紧凑派发树面板：对照原型 `prototypes/noel-agent-list.html` 的 `.graph`。

use cpui_render::{Font, Frame, Rect};
use winc_agent::{State, TreeOptions};
use winc_i18n::t;
use winc_layout::agents::tree_panel as panel_layout;
use winc_layout::scrollbar_thumb;

use super::{AgentColors, draw_icon, draw_status_mark, small_ascent, truncate_text};
use crate::app::agents::AgentTarget;
use crate::app::{App, Hover, ScrollArea};

/// 在编辑区右侧绘制当前 agent 所在整棵派发树的紧凑面板；返回左侧终端应使用的区域。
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

    let (term_rect, layout) =
        panel_layout(editor, app.agents.panel_width, &forest, app.agents.panel_scroll);
    app.agents.panel_area = layout.chrome.body;
    app.agents.panel_content_h = layout.content_h;

    let chrome = layout.chrome;
    frame.surface(chrome.panel, colors.bg);

    // 左侧分隔线（悬停或拖动时高亮）。
    let div_active =
        app.agents.panel_resizing.is_some() || app.pointer.hover == Hover::AgentPanelDivider;
    frame.rect_clipped(
        Rect::new(chrome.panel.x, chrome.panel.y, 1.0, chrome.panel.h),
        0.0,
        if div_active { colors.run } else { colors.border },
        editor,
    );
    app.hits
        .agents
        .push((chrome.divider, AgentTarget::PanelDivider));

    // 36px 顶栏：「派发树」+ 非零状态计数 + 右侧关闭按钮。
    let small_font = Font::ui(app.fonts.ui_small);
    let s_ascent = small_ascent(app);
    let h_base = chrome.header.y + (chrome.header.h + s_ascent * 0.72) / 2.0;
    let title = t!("agents-dispatch-tree");
    let mut hx = chrome.header.x + 12.0;
    frame.text(small_font, (hx, h_base), title, colors.text, chrome.header);
    frame.text(small_font, (hx + 0.4, h_base), title, colors.text, chrome.header);
    hx += frame.measure(small_font, title) + 10.0;

    let (mut n_need, mut n_run, mut n_done) = (0usize, 0usize, 0usize);
    for node in &forest.nodes {
        if let Some(t) = reg.get(&node.address) {
            match t.state() {
                State::Blocked(_) | State::Error => n_need += 1,
                State::Working => n_run += 1,
                State::Done => n_done += 1,
                _ => {}
            }
        }
    }
    let spin_turn = if cfg!(test) || !app.animations_on() {
        0.0
    } else {
        crate::icons::spin_turn()
    };
    for (state, count) in [
        (State::Blocked(None), n_need),
        (State::Working, n_run),
        (State::Done, n_done),
    ] {
        if count == 0 {
            continue;
        }
        let num = count.to_string();
        let nw = frame.measure(small_font, &num);
        if hx + 16.0 + nw > chrome.close.x - 4.0 {
            break;
        }
        draw_status_mark(
            frame,
            state,
            (hx + 6.0, chrome.header.y + chrome.header.h / 2.0),
            12.0,
            spin_turn,
            colors,
            chrome.header,
        );
        frame.text(
            small_font,
            (hx + 15.0, h_base),
            &num,
            colors.state_color(state),
            chrome.header,
        );
        hx += 15.0 + nw + 9.0;
    }

    let close_hovered = app.pointer.hover == Hover::Agent(AgentTarget::PanelClose.key());
    if close_hovered {
        frame.rect_clipped(chrome.close, 6.0, colors.hover, chrome.header);
    }
    let cc = (
        chrome.close.x + chrome.close.w / 2.0,
        chrome.close.y + chrome.close.h / 2.0,
    );
    crate::icons::close(frame, cc, 7.5, if close_hovered { colors.text } else { colors.muted }, chrome.header);
    app.hits.agents.push((chrome.close, AgentTarget::PanelClose));

    // 圆角折线连接器（对齐父节点 14px 图标中心）。
    for link in &layout.links {
        let x = link.corner_x.round();
        let y0 = link.from.1.floor();
        let y1 = link.to.1.round();
        let x1 = link.to.0.round();
        let bounds = Rect::new(x - 1.0, y0 - 1.0, (x1 - x).abs() + 2.0, (y1 - y0).abs() + 2.0);
        if bounds.intersect(chrome.body).w <= 0.0 || bounds.intersect(chrome.body).h <= 0.0 {
            continue;
        }
        // 折线连接器（对齐父节点 14px 图标中心，直落到子节点行中线）。
        if y1 > y0 {
            frame.rect_clipped(
                Rect::new(x, y0, 1.0, (y1 - y0).max(1.0)),
                0.0,
                colors.wire,
                chrome.body,
            );
        }
        if x1 > x {
            frame.rect_clipped(
                Rect::new(x, y1, (x1 - x).max(1.0), 1.0),
                0.0,
                colors.wire,
                chrome.body,
            );
        }
    }

    // 紧凑 26px 单行树节点。
    let scale = app.metrics.scale;
    let hover = app.pointer.hover;
    let row_font = Font::ui((app.fonts.ui - 0.5).max(11.0));
    let row_ascent = app.metrics.ui.ascent * ((app.fonts.ui - 0.5).max(11.0) / app.fonts.ui.max(1.0));

    for &(idx, rect) in &layout.rows {
        let node = &forest.nodes[idx];
        let Some(term) = reg.get(&node.address) else {
            continue;
        };
        let visible = rect.intersect(chrome.body);
        if visible.w <= 0.0 || visible.h <= 0.0 {
            continue;
        }
        let target = AgentTarget::HopNode(node.address.clone());
        let selected = node.address == current_address;
        let hovered = hover == Hover::Agent(target.key());
        if selected {
            frame.rect_clipped(rect, 5.0, colors.selected, chrome.body);
        } else if hovered {
            frame.rect_clipped(rect, 5.0, colors.hover, chrome.body);
        }

        let state = term.state();
        let icon_rect = Rect::new(rect.x + 7.0, (rect.y + (rect.h - 14.0) / 2.0).round(), 14.0, 14.0);
        frame.with_opacity(if state == State::Exited { 0.55 } else { 1.0 }, |frame| {
            draw_icon(
                frame,
                winc_agent::describe::icon_kind(term),
                icon_rect,
                scale,
                colors.muted,
                chrome.body,
            );
        });

        let mark_cx = rect.right() - 13.0;
        let mark_cy = rect.y + rect.h / 2.0;
        let mark_colors = if selected {
            colors.on_selected()
        } else {
            colors
        };
        draw_status_mark(
            frame,
            state,
            (mark_cx, mark_cy),
            12.0,
            spin_turn,
            mark_colors,
            chrome.body,
        );

        let text_x = icon_rect.right() + 7.0;
        let title =
            winc_agent::describe::job(term).unwrap_or_else(|| winc_agent::describe::name(term));
        let text_color = if state.needs_attention() {
            colors.state_color(state)
        } else if selected || hovered {
            colors.text
        } else if state == State::Exited {
            colors.soft
        } else {
            colors.muted
        };
        let shown = truncate_text(frame, row_font, &title, (mark_cx - 10.0 - text_x).max(0.0));
        let base_y = rect.y + (rect.h + row_ascent * 0.72) / 2.0;
        frame.text(row_font, (text_x, base_y), &shown, text_color, chrome.body);

        app.hits.agents.push((visible, target));
    }

    drop(hub);

    if let Some(thumb) = scrollbar_thumb(chrome.body, app.agents.panel_scroll, layout.content_h) {
        let look = app.scrollbar_look(
            ScrollArea::AgentsTreePanel,
            0,
            app.agents.panel_scroll,
            Some(chrome.body),
        );
        crate::view::draw_thumb(frame, &p, thumb, look);
    }

    term_rect
}
