//! 看板与派发树节点卡片和连线绘制。

use cpui_render::{Color, Font, Frame, Rect};
use winc_agent::{Node, State, Terminal};
use winc_layout::agents::Link;

use super::{
    AgentColors, draw_dashed_rect, draw_diff_badge, draw_icon, draw_rounded_border,
    draw_status_mark, format_elapsed, measure_diff_badge,
};
use crate::app::App;

/// 绘制一条父子折线连线（横向→竖向→横向）。
pub(crate) fn draw_link(
    frame: &mut Frame<'_>,
    link: &Link,
    color: Color,
    clip: Rect,
) {
    let min_x = link.from.0.min(link.to.0).min(link.corner_x);
    let max_x = link.from.0.max(link.to.0).max(link.corner_x);
    let min_y = link.from.1.min(link.to.1);
    let max_y = link.from.1.max(link.to.1);
    let bounds = Rect::new(min_x - 1.0, min_y - 1.0, max_x - min_x + 2.0, max_y - min_y + 2.0);
    if bounds.intersect(clip).w <= 0.0 || bounds.intersect(clip).h <= 0.0 {
        return;
    }

    // 父节点出线 -> corner_x
    let x0 = link.from.0.min(link.corner_x);
    let w0 = (link.corner_x - link.from.0).abs().max(1.0);
    frame.rect_clipped(Rect::new(x0, link.from.1.round(), w0, 1.0), 0.0, color, clip);

    // 竖线
    if (link.to.1 - link.from.1).abs() > 0.5 {
        let y0 = link.from.1.min(link.to.1);
        let h = (link.to.1 - link.from.1).abs().max(1.0);
        frame.rect_clipped(Rect::new(link.corner_x.round(), y0, 1.0, h), 0.0, color, clip);
    }

    // corner_x -> 子节点入线
    let x1 = link.corner_x.min(link.to.0);
    let w1 = (link.to.0 - link.corner_x).abs().max(1.0);
    frame.rect_clipped(Rect::new(x1, link.to.1.round(), w1, 1.0), 0.0, color, clip);
}

/// 节点卡片的显示状态标志。
#[derive(Debug, Clone, Copy)]
pub(crate) struct NodeStyle {
    pub(crate) compact: bool,
    pub(crate) hovered: bool,
    pub(crate) focused: bool,
    pub(crate) selected: bool,
    pub(crate) dimmed: bool,
    pub(crate) show_elapsed: bool,
    pub(crate) scale: f32,
}

/// 绘制单个 agent 节点卡片（不可见时直接跳过）；若传入单 agent `badge` 则在第二行右侧绘制并
/// 返回徽章矩形。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_node_card(
    app: &App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    rect: Rect,
    node: &Node,
    term: &Terminal,
    now: u64,
    style: NodeStyle,
    badge: Option<&crate::app::agents::changes::ChangesBadge>,
    clip: Rect,
) -> Option<Rect> {
    let vis = rect.intersect(clip);
    if vis.w <= 0.0 || vis.h <= 0.0 {
        return None;
    }
    let mut badge_hit = None;

    let opacity = if style.dimmed { 0.3 } else { 1.0 };
    frame.with_opacity(opacity, |frame| {
        let state = term.state();
        let radius = if style.compact { 10.0 } else { 12.0 };
        let (fill, stroke) = if node.ghost {
            (Color::hex(0).alpha(0.0), colors.ghost_border)
        } else if style.selected {
            (colors.selected, colors.accent)
        } else {
            match state {
                State::Blocked(_) => (colors.warn_bg, colors.warn_border),
                State::Error => (colors.err_bg, colors.err_border),
                _ => (colors.card, colors.border),
            }
        };

        if !node.ghost {
            frame.rect_clipped(rect, radius, fill, clip);
        }
        let border_color = if style.hovered || style.focused {
            colors.accent
        } else {
            stroke
        };
        if node.ghost && !style.hovered && !style.focused {
            draw_dashed_rect(frame, rect, border_color, clip);
        } else {
            draw_rounded_border(frame, rect, radius, border_color, clip);
        }

        let pad_x = if style.compact { 10.0 } else { 14.0 };
        let icon_edge = if style.compact { 18.0 } else { 22.0 };
        let icon_rect = Rect::new(
            rect.x + pad_x,
            (rect.y + (rect.h - icon_edge) / 2.0).round(),
            icon_edge,
            icon_edge,
        );
        let icon_color = if node.ghost { colors.soft } else { colors.muted };
        frame.with_opacity(if node.ghost { 0.45 } else { 1.0 }, |frame| {
            draw_icon(
                frame,
                winc_agent::describe::icon_kind(term),
                icon_rect,
                style.scale,
                icon_color,
                clip,
            );
        });

        let text_x = icon_rect.right() + if style.compact { 9.0 } else { 12.0 };
        let right = rect.right() - pad_x;
        let row1_y = if style.compact {
            rect.y + 8.0
        } else {
            rect.y + 13.0
        };
        let row2_y = if style.compact {
            rect.y + 27.0
        } else {
            rect.y + 37.0
        };
        let ui_font = Font::ui(app.fonts.ui);
        let small_font = Font::ui(app.fonts.ui_small);

        // 右侧状态圆点 + 状态词（+ 用时）。
        let word = super::state_word(state);
        let elapsed_text = if style.show_elapsed {
            let ms = winc_agent::describe::elapsed_ms(term, now);
            format!(" · {}", format_elapsed(ms))
        } else {
            String::new()
        };
        let status_label = format!("{word}{elapsed_text}");
        let status_color = if state.needs_attention() {
            colors.state_color(state)
        } else if matches!(state, State::Working | State::Done) {
            colors.muted
        } else {
            colors.soft
        };
        let status_w = frame.measure(small_font, &status_label);
        let status_x = (right - status_w).max(text_x + 40.0);
        let mark_cx = status_x - 9.0;
        let mark_cy = row1_y + app.fonts.ui * 0.50;
        if mark_cx > text_x + 12.0 {
            let spin_turn = if cfg!(test) || !app.animations_on() {
                0.0
            } else {
                crate::icons::spin_turn()
            };
            draw_status_mark(frame, state, (mark_cx, mark_cy), spin_turn, colors, clip);
        }
        frame.text(
            small_font,
            (status_x, row1_y + app.metrics.ui.ascent * 0.92),
            &status_label,
            status_color,
            clip,
        );

        // 左侧标题（名称 + 种类）。
        let name = winc_agent::describe::name(term);
        let kind = winc_agent::describe::kind(term);
        let name_max = (mark_cx - 16.0 - text_x).max(0.0);
        let name_clip = clip.intersect(Rect::new(text_x, rect.y, name_max, rect.h));
        let name_color = if node.ghost {
            colors.muted
        } else {
            colors.text
        };
        let shown_name = truncate_text(frame, ui_font, &name, name_max);
        frame.text(
            ui_font,
            (text_x, row1_y + app.metrics.ui.ascent),
            &shown_name,
            name_color,
            name_clip,
        );
        if !style.compact && kind != name {
            let name_w = frame.measure(ui_font, &shown_name);
            let kind_x = text_x + name_w + 6.0;
            if kind_x < mark_cx - 24.0 {
                let kind_max = (mark_cx - 16.0 - kind_x).max(0.0);
                let shown_kind = truncate_text(frame, small_font, &kind, kind_max);
                frame.text(
                    small_font,
                    (kind_x, row1_y + app.metrics.ui.ascent * 0.95),
                    &shown_kind,
                    colors.soft,
                    name_clip,
                );
            }
        }

        // 第二行：任务说明（父级缺失时前缀标注），右侧可选双色改动统计徽章。
        let task_raw = winc_agent::describe::task(term);
        let task_text = if node.missing_parent {
            format!("{} · {task_raw}", winc_i18n::t!("agents-missing-parent"))
        } else {
            task_raw
        };
        let mut task_right = right;
        if let Some(badge) = badge {
            let bw = measure_diff_badge(app, frame, badge) + 12.0;
            if right - bw > text_x + 48.0 {
                let bh = 18.0;
                let brect = Rect::new(right - bw, row2_y - 2.0, bw, bh);
                frame.rect_clipped(brect, 5.0, colors.hover, clip);
                draw_diff_badge(
                    app,
                    frame,
                    colors,
                    brect.x + 6.0,
                    brect.y + super::small_ascent(app) + 2.0,
                    badge,
                    clip,
                );
                badge_hit = Some(brect);
                task_right = brect.x - 8.0;
            }
        }
        let task_max = (task_right - text_x).max(0.0);
        let shown_task = truncate_text(frame, small_font, &task_text, task_max);
        frame.text(
            small_font,
            (text_x, row2_y + super::small_ascent(app)),
            &shown_task,
            colors.muted,
            clip,
        );
    });
    badge_hit
}

/// 按像素宽度截短文本，末尾补省略号。
pub(crate) fn truncate_text(
    frame: &mut Frame<'_>,
    font: Font,
    text: &str,
    max_w: f32,
) -> String {
    if max_w <= 0.0 || text.is_empty() {
        return String::new();
    }
    if frame.measure(font, text) <= max_w {
        return text.to_owned();
    }
    let ellipsis = "…";
    let ellipsis_w = frame.measure(font, ellipsis);
    if ellipsis_w >= max_w {
        return ellipsis.to_owned();
    }
    let mut out = String::new();
    for ch in text.chars() {
        out.push(ch);
        if frame.measure(font, &out) + ellipsis_w > max_w {
            out.pop();
            break;
        }
    }
    out.push('…');
    out
}
