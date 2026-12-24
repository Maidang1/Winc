//! 窗口最左侧 Agent 工作区栏绘制：与设计稿 `.rl` 一致的圆角按钮、柔和工作区徽章、等待角标、运行点与打开目录按钮。

use cpui_render::{Color, Font, Frame, Rect};

use super::{AgentColors, draw_rounded_border, draw_tree_icon};
use crate::app::agents::AgentTarget;
use crate::app::{App, Hover};

/// 工作区按钮外框边长（逻辑像素）。
const BTN: f32 = 34.0;
/// 按钮内工作区徽章边长（逻辑像素）。
const TILE: f32 = 24.0;
/// 相邻按钮间距（逻辑像素）。
const BTN_GAP: f32 = 4.0;

/// 绘制左侧工作区栏。
pub(in crate::view) fn draw_rail(app: &mut App, frame: &mut Frame<'_>) {
    let rail = app.layout.rail;
    if rail.w <= 0.0 || rail.h <= 0.0 {
        return;
    }
    let p = app.palette.clone();
    let colors = AgentColors::of(&p);
    frame.surface_clipped(rail, 0.0, p.frame_bg, rail);

    let ws_pairs = app.agents_rail_workspaces_canon();
    let mut ws_counts: Vec<(usize, usize)> = vec![(0, 0); ws_pairs.len()];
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
    let machines = app.hc_all_machines();
    let hc_workspaces = app.state.agents.hc_workspaces.clone();
    let mut hc_ws_counts: Vec<(usize, usize)> = vec![(0, 0); hc_workspaces.len()];
    let mut machine_counts: Vec<(usize, usize)> = vec![(0, 0); machines.len()];
    for term in &candidates {
        let st = term.state();
        let waiting = st.needs_attention();
        let running = st == winc_agent::State::Working;
        if waiting {
            total_waiting += 1;
        }
        if let Some(m) = term.machine() {
            let (root_addr, cwd) = {
                let hub = app.agents_hub();
                let hub = hub.borrow();
                let (r, _, c) = crate::app::agents::ownership::root_info(term, hub.registry());
                (r, c)
            };
            if let Some(owner_ws) =
                crate::app::agents::ownership::resolve_hc_workspace_owner(
                    &root_addr,
                    &cwd,
                    &hc_workspaces,
                )
                && let Some(idx) = hc_workspaces.iter().position(|w| *w == owner_ws)
            {
                if waiting {
                    hc_ws_counts[idx].0 += 1;
                }
                if running {
                    hc_ws_counts[idx].1 += 1;
                }
            }
            if let Some(idx) = machines.iter().position(|(name, _)| name == m) {
                if waiting {
                    machine_counts[idx].0 += 1;
                }
                if running {
                    machine_counts[idx].1 += 1;
                }
            }
            continue;
        }
        if let Some(owner) = app.agent_owner_in(term, &ws_pairs) {
            let c = crate::app::agents::ownership::canonical(&owner);
            if let Some(idx) = ws_pairs.iter().position(|(_, w)| *w == c) {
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
        frame.rect_clipped(ov_rect, 9.0, colors.card, rail);
        draw_rounded_border(frame, ov_rect, 9.0, colors.border, rail);
    } else if ov_hover {
        frame.rect_clipped(ov_rect, 9.0, colors.hover, rail);
    }
    let icon_color = if ov_active { colors.text } else { colors.muted };
    draw_tree_icon(
        frame,
        (ov_rect.x + ov_rect.w / 2.0, ov_rect.y + ov_rect.h / 2.0),
        16.0,
        icon_color,
        rail,
    );
    if total_waiting > 0 {
        draw_count_badge(app, frame, ov_rect, total_waiting, colors.warn, p.frame_bg, colors.card, rail);
    }
    app.hits.agents.push((ov_rect, ov_target));

    y += BTN + 6.0;
    frame.rect_clipped(
        Rect::new((rail.x + (rail.w - 22.0) / 2.0).round(), y, 22.0, 1.0),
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
    let initials_font = Font::ui(app.fonts.initials);
    // 底部预留 HC 远程主机入口按钮，以及最多若干台已配置主机徽章。
    let hc_btn_h = BTN + 6.0;
    let hc_list_cap = machines.len().min(4);
    let hc_section_h = if hc_list_cap > 0 {
        13.0 + hc_list_cap as f32 * (BTN + BTN_GAP)
    } else {
        0.0
    };
    let ws_limit_y = (rail.bottom() - hc_btn_h - hc_section_h - BTN - 10.0).max(y);

    for (i, (ws, ws_canon)) in ws_pairs.into_iter().enumerate() {
        if y + BTN > ws_limit_y {
            break;
        }
        let btn_rect = Rect::new(x, y, BTN, BTN);
        let active = !ov_active
            && app.agents.active_remote.is_none()
            && current_canon.as_ref() == Some(&ws_canon);
        let target = AgentTarget::Workspace(ws.clone());
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        if active {
            frame.rect_clipped(btn_rect, 9.0, colors.card, rail);
            draw_rounded_border(frame, btn_rect, 9.0, colors.border, rail);
        } else if hovered {
            frame.rect_clipped(btn_rect, 9.0, colors.hover, rail);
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
            frame.rect_clipped(tile, 6.0, badge.background, rail);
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
            let ring = Rect::new(btn_rect.right() - 10.0, btn_rect.bottom() - 10.0, 10.0, 10.0);
            let dot = Rect::new(btn_rect.right() - 8.75, btn_rect.bottom() - 8.75, 7.5, 7.5);
            frame.rect_clipped(ring, 5.0, p.frame_bg, rail);
            frame.rect_clipped(dot, 3.75, colors.err, rail);
        } else if running > 0 {
            let ring = Rect::new(btn_rect.right() - 10.0, btn_rect.bottom() - 10.0, 10.0, 10.0);
            let dot = Rect::new(btn_rect.right() - 8.75, btn_rect.bottom() - 8.75, 7.5, 7.5);
            frame.rect_clipped(ring, 5.0, p.frame_bg, rail);
            frame.rect_clipped(dot, 3.75, colors.accent, rail);
        }
        app.hits.agents.push((btn_rect, target));
        y += BTN + BTN_GAP;
    }

    // 已固定的 HC 远端工作区（与本机工作区区分：外框加细边，右下角显示所属机器连接状态点）。
    for (i, hc_ws) in hc_workspaces.iter().enumerate() {
        if y + BTN > ws_limit_y {
            break;
        }
        let btn_rect = Rect::new(x, y, BTN, BTN);
        let active = !ov_active && app.agents.active_remote.as_ref() == Some(hc_ws);
        let target = AgentTarget::HcWorkspace(hc_ws.clone());
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        if active {
            frame.rect_clipped(btn_rect, 9.0, colors.card, rail);
            draw_rounded_border(frame, btn_rect, 9.0, colors.border, rail);
        } else if hovered {
            frame.rect_clipped(btn_rect, 9.0, colors.hover, rail);
        }
        let name = hc_ws.folder_name();
        let seed_path = std::path::PathBuf::from(format!("hc://{}{}", hc_ws.machine, hc_ws.path));
        let badge = app.palette.project_badge(name, app.state.badge_color(&seed_path));
        let tile = Rect::new(
            (btn_rect.x + (btn_rect.w - TILE) / 2.0).round(),
            (btn_rect.y + (btn_rect.h - TILE) / 2.0).round(),
            TILE,
            TILE,
        );
        let (waiting, running) = hc_ws_counts[i];
        frame.with_opacity(
            if active || hovered || waiting > 0 || running > 0 {
                1.0
            } else {
                0.85
            },
            |frame| {
                frame.rect_clipped(tile, 6.0, badge.background, rail);
                draw_rounded_border(frame, tile, 6.0, colors.border, rail);
                let tw = frame.measure(initials_font, &badge.initials);
                let tx = tile.x + (tile.w - tw) / 2.0;
                let ty = tile.y + (tile.h + app.metrics.ui.ascent * 0.72) / 2.0;
                frame.text(initials_font, (tx, ty), &badge.initials, badge.text, rail);
            },
        );
        if waiting > 0 {
            draw_count_badge(
                app,
                frame,
                btn_rect,
                waiting,
                colors.warn,
                p.frame_bg,
                colors.card,
                rail,
            );
        }
        let m_state = machines
            .iter()
            .find(|(n, _)| n == &hc_ws.machine)
            .and_then(|(_, meta)| meta.as_ref().map(|m| &m.state));
        let dot_color = if running > 0 {
            colors.accent
        } else {
            match m_state {
                Some(winc_agent::MachineState::NeedsLogin) => colors.warn,
                Some(winc_agent::MachineState::Unreachable) => colors.err,
                Some(winc_agent::MachineState::Connecting) => colors.accent,
                Some(winc_agent::MachineState::Connected) => colors.ok,
                _ => colors.soft,
            }
        };
        let ring = Rect::new(btn_rect.right() - 10.0, btn_rect.bottom() - 10.0, 10.0, 10.0);
        let dot = Rect::new(btn_rect.right() - 8.75, btn_rect.bottom() - 8.75, 7.5, 7.5);
        frame.rect_clipped(ring, 5.0, p.frame_bg, rail);
        frame.rect_clipped(dot, 3.75, dot_color, rail);
        app.hits.agents.push((btn_rect, target));
        y += BTN + BTN_GAP;
    }

    // 「打开目录」加号按钮。
    if y + BTN <= (rail.bottom() - hc_btn_h - hc_section_h - 4.0) {
        let add_rect = Rect::new(x, y, BTN, BTN);
        let add_target = AgentTarget::OpenFolder;
        let add_hover = app.pointer.hover == Hover::Agent(add_target.key());
        if add_hover {
            frame.rect_clipped(add_rect, 9.0, colors.hover, rail);
        }
        crate::icons::plus(
            frame,
            (add_rect.x + add_rect.w / 2.0, add_rect.y + add_rect.h / 2.0),
            11.0,
            if add_hover { colors.text } else { colors.muted },
            rail,
        );
        app.hits.agents.push((add_rect, add_target));
    }

    // 底部 HC 远程主机入口按钮。
    let hc_rect = Rect::new(x, (rail.bottom() - BTN - 6.0).round(), BTN, BTN);
    let hc_target = AgentTarget::HcMachines;
    let hc_hover = app.pointer.hover == Hover::Agent(hc_target.key());
    if hc_hover {
        frame.rect_clipped(hc_rect, 9.0, colors.hover, rail);
    }
    super::draw_server_icon(
        frame,
        (hc_rect.x + hc_rect.w / 2.0, hc_rect.y + hc_rect.h / 2.0),
        15.0,
        if hc_hover { colors.text } else { colors.muted },
        rail,
    );
    app.hits.agents.push((hc_rect, hc_target));

    // 底部按钮上方渲染 HC 远端机器轮廓徽章（与本机实心徽章区分）。
    if !machines.is_empty() {
        let shown = machines.len().min(hc_list_cap);
        let mut my = hc_rect.y - BTN - BTN_GAP;
        for (idx, (name, meta)) in machines.iter().take(shown).enumerate().rev() {
            if my < y + 8.0 {
                break;
            }
            let btn_rect = Rect::new(x, my.round(), BTN, BTN);
            let target = AgentTarget::Machine(name.clone());
            let hovered = app.pointer.hover == Hover::Agent(target.key());
            if hovered {
                frame.rect_clipped(btn_rect, 9.0, colors.hover, rail);
            }
            let tile = Rect::new(
                (btn_rect.x + (btn_rect.w - TILE) / 2.0).round(),
                (btn_rect.y + (btn_rect.h - TILE) / 2.0).round(),
                TILE,
                TILE,
            );
            frame.rect_clipped(tile, 6.0, colors.card, rail);
            draw_rounded_border(frame, tile, 6.0, colors.border, rail);
            let mono = crate::app::agents::machines::machine_monogram(name);
            let tw = frame.measure(initials_font, &mono);
            frame.text(
                initials_font,
                (
                    tile.x + (tile.w - tw) / 2.0,
                    tile.y + (tile.h + app.metrics.ui.ascent * 0.72) / 2.0,
                ),
                &mono,
                colors.muted,
                rail,
            );
            let (waiting, running) = machine_counts[idx];
            if waiting > 0 {
                draw_count_badge(
                    app,
                    frame,
                    btn_rect,
                    waiting,
                    colors.warn,
                    p.frame_bg,
                    colors.card,
                    rail,
                );
            }
            let dot_color = match meta.as_ref().map(|m| &m.state) {
                Some(winc_agent::MachineState::NeedsLogin) => colors.warn,
                Some(winc_agent::MachineState::Unreachable) => colors.err,
                Some(winc_agent::MachineState::Connecting) => colors.accent,
                Some(winc_agent::MachineState::Connected) if running > 0 => colors.accent,
                Some(winc_agent::MachineState::Connected) => colors.ok,
                _ => colors.soft,
            };
            let ring = Rect::new(btn_rect.right() - 10.0, btn_rect.bottom() - 10.0, 10.0, 10.0);
            let dot = Rect::new(btn_rect.right() - 8.75, btn_rect.bottom() - 8.75, 7.5, 7.5);
            frame.rect_clipped(ring, 5.0, p.frame_bg, rail);
            frame.rect_clipped(dot, 3.75, dot_color, rail);
            app.hits.agents.push((btn_rect, target));
            my -= BTN + BTN_GAP;
        }
        let div_y = (my + BTN + BTN_GAP - 7.0).round();
        if div_y > rail.y + 40.0 {
            frame.rect_clipped(
                Rect::new((rail.x + (rail.w - 22.0) / 2.0).round(), div_y, 22.0, 1.0),
                0.0,
                colors.border,
                rail,
            );
        }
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
    let font = Font::ui((app.fonts.ui_small - 1.5).max(9.5));
    let w = (frame.measure(font, &text) + 7.0).max(15.0);
    let badge = Rect::new((btn.right() - w + 4.0).round(), btn.y - 2.0, w, 15.0);
    frame.rect_clipped(badge.inset(-1.5, -1.5), 9.0, ring_bg, clip);
    frame.rect_clipped(badge, 7.5, bg, clip);
    let tw = frame.measure(font, &text);
    frame.text(
        font,
        (badge.x + (badge.w - tw) / 2.0, badge.y + 11.0),
        &text,
        fg,
        clip,
    );
}
