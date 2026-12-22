//! 窗口最左侧 Agent 工作区栏绘制：与设计稿 `.rl` 一致的圆角按钮、柔和工作区徽章、等待角标、运行点与打开目录按钮。

use cpui_render::{Color, Font, Frame, Rect};

use super::{AgentColors, draw_rounded_border, draw_tree_icon};
use crate::app::agents::AgentTarget;
use crate::app::{App, Hover};

/// 工作区按钮外框边长（逻辑像素）。
const BTN: f32 = 42.0;
/// 按钮内工作区徽章边长（逻辑像素）。
const TILE: f32 = 30.0;
/// 相邻按钮间距（逻辑像素）。
const BTN_GAP: f32 = 5.0;

/// 绘制左侧工作区栏。
pub(in crate::view) fn draw_rail(app: &mut App, frame: &mut Frame<'_>) {
    let rail = app.layout.rail;
    if rail.w <= 0.0 || rail.h <= 0.0 {
        return;
    }
    let p = app.palette.clone();
    let colors = AgentColors::of(&p);
    frame.surface_clipped(rail, 0.0, p.frame_bg, rail);

    let workspaces = app.agents_rail_workspaces();
    let mut ws_counts: Vec<(usize, usize)> = vec![(0, 0); workspaces.len()];
    let mut total_waiting = 0usize;
    let candidates: Vec<winc_agent::Terminal> = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        reg.iter()
            .filter(|t| winc_agent::tree::is_candidate(t, reg.terminals()))
            .cloned()
            .collect()
    };
    let canon_ws: Vec<_> = workspaces
        .iter()
        .map(|w| crate::app::agents::ownership::canonical(w))
        .collect();
    for term in &candidates {
        let st = term.state();
        let waiting = st.needs_attention();
        let running = st == winc_agent::State::Working;
        if waiting {
            total_waiting += 1;
        }
        if let Some(owner) = app.agent_owner(term) {
            let c = crate::app::agents::ownership::canonical(&owner);
            if let Some(idx) = canon_ws.iter().position(|w| *w == c) {
                if waiting {
                    ws_counts[idx].0 += 1;
                }
                if running {
                    ws_counts[idx].1 += 1;
                }
            }
        }
    }

    let top_inset = if cfg!(target_os = "macos") && !app.is_fullscreen() {
        44.0
    } else {
        10.0
    };
    let x = (rail.x + (rail.w - BTN) / 2.0).round();
    let mut y = rail.y + top_inset;

    // 顶部「所有工作区」总览按钮（派发树图标）。
    let ov_rect = Rect::new(x, y, BTN, BTN);
    let ov_target = AgentTarget::Overview;
    let ov_active = app.agents.overview;
    let ov_hover = app.pointer.hover == Hover::Agent(ov_target.key());
    if ov_active {
        frame.rect_clipped(ov_rect, 11.0, colors.card, rail);
        draw_rounded_border(frame, ov_rect, 11.0, colors.border, rail);
    } else if ov_hover {
        frame.rect_clipped(ov_rect, 11.0, colors.hover, rail);
    }
    let icon_color = if ov_active { colors.text } else { colors.muted };
    draw_tree_icon(
        frame,
        (ov_rect.x + ov_rect.w / 2.0, ov_rect.y + ov_rect.h / 2.0),
        19.0,
        icon_color,
        rail,
    );
    if total_waiting > 0 {
        draw_count_badge(app, frame, ov_rect, total_waiting, colors.warn, p.frame_bg, colors.card, rail);
    }
    app.hits.agents.push((ov_rect, ov_target));

    y += BTN + 6.0;
    frame.rect_clipped(
        Rect::new((rail.x + (rail.w - 28.0) / 2.0).round(), y, 28.0, 1.0),
        0.0,
        colors.border,
        rail,
    );
    y += 1.0 + 6.0;

    let current_canon = app
        .editor
        .root()
        .map(crate::app::agents::ownership::canonical);
    let parked_alerts: Vec<_> = app
        .link
        .shared
        .parked_alerts
        .borrow()
        .iter()
        .map(|p| crate::app::agents::ownership::canonical(p))
        .collect();
    let initials_font = Font::ui(app.fonts.initials + 1.0);

    for (i, ws) in workspaces.into_iter().enumerate() {
        if y + BTN > rail.bottom() - BTN - 12.0 {
            break;
        }
        let btn_rect = Rect::new(x, y, BTN, BTN);
        let ws_canon = crate::app::agents::ownership::canonical(&ws);
        let active = !ov_active && current_canon.as_ref() == Some(&ws_canon);
        let target = AgentTarget::Workspace(ws.clone());
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        if active {
            frame.rect_clipped(btn_rect, 11.0, colors.card, rail);
            draw_rounded_border(frame, btn_rect, 11.0, colors.border, rail);
        } else if hovered {
            frame.rect_clipped(btn_rect, 11.0, colors.hover, rail);
        }

        let name = ws
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("?");
        let badge = app.palette.project_badge(name, app.state.badge_color(&ws));
        let tile = Rect::new(
            (btn_rect.x + (btn_rect.w - TILE) / 2.0).round(),
            (btn_rect.y + (btn_rect.h - TILE) / 2.0).round(),
            TILE,
            TILE,
        );
        frame.with_opacity(if active || hovered || ws_counts[i].0 > 0 || ws_counts[i].1 > 0 { 1.0 } else { 0.8 }, |frame| {
            frame.rect_clipped(tile, 8.0, badge.background, rail);
            let tw = frame.measure(initials_font, &badge.initials);
            let tx = tile.x + (tile.w - tw) / 2.0;
            let ty = tile.y + (tile.h + app.metrics.ui.ascent * 0.72) / 2.0;
            frame.text(initials_font, (tx, ty), &badge.initials, badge.text, rail);
        });

        let (waiting, running) = ws_counts[i];
        if waiting > 0 {
            draw_count_badge(app, frame, btn_rect, waiting, colors.warn, p.frame_bg, colors.card, rail);
        }
        if parked_alerts.iter().any(|p| p == &ws_canon) {
            let ring = Rect::new(btn_rect.right() - 12.0, btn_rect.bottom() - 12.0, 12.0, 12.0);
            let dot = Rect::new(btn_rect.right() - 10.5, btn_rect.bottom() - 10.5, 9.0, 9.0);
            frame.rect_clipped(ring, 6.0, p.frame_bg, rail);
            frame.rect_clipped(dot, 4.5, colors.err, rail);
        } else if running > 0 {
            let ring = Rect::new(btn_rect.right() - 12.0, btn_rect.bottom() - 12.0, 12.0, 12.0);
            let dot = Rect::new(btn_rect.right() - 10.5, btn_rect.bottom() - 10.5, 9.0, 9.0);
            frame.rect_clipped(ring, 6.0, p.frame_bg, rail);
            frame.rect_clipped(dot, 4.5, colors.accent, rail);
        }
        app.hits.agents.push((btn_rect, target));
        y += BTN + BTN_GAP;
    }

    // 「打开目录」加号按钮。
    if y + BTN <= rail.bottom() - 6.0 {
        let add_rect = Rect::new(x, y, BTN, BTN);
        let add_target = AgentTarget::OpenFolder;
        let add_hover = app.pointer.hover == Hover::Agent(add_target.key());
        if add_hover {
            frame.rect_clipped(add_rect, 11.0, colors.hover, rail);
        }
        crate::icons::plus(
            frame,
            (add_rect.x + add_rect.w / 2.0, add_rect.y + add_rect.h / 2.0),
            12.0,
            if add_hover { colors.text } else { colors.muted },
            rail,
        );
        app.hits.agents.push((add_rect, add_target));
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_count_badge(
    app: &App,
    frame: &mut Frame<'_>,
    btn: Rect,
    count: usize,
    bg: Color,
    ring_bg: Color,
    fg: Color,
    clip: Rect,
) {
    let text = if count > 9 {
        "9+".to_owned()
    } else {
        count.to_string()
    };
    let font = Font::ui((app.fonts.ui_small - 1.0).max(10.0));
    let w = (frame.measure(font, &text) + 8.0).max(17.0);
    let badge = Rect::new((btn.right() - w + 4.0).round(), btn.y - 2.0, w, 17.0);
    frame.rect_clipped(badge.inset(-2.0, -2.0), 10.5, ring_bg, clip);
    frame.rect_clipped(badge, 8.5, bg, clip);
    let tw = frame.measure(font, &text);
    frame.text(
        font,
        (badge.x + (badge.w - tw) / 2.0, badge.y + 12.5),
        &text,
        fg,
        clip,
    );
}
