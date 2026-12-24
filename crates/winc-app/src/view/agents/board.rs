//! Agent 看板标签页绘制：顶栏筛选、启动菜单、断线提示、空态与派发树画布。

use cpui_render::{Font, Frame, Rect};
use winc_agent::{ConnectionState, Forest};
use winc_i18n::t;
use winc_layout::agents::{BOARD_HEADER_H, board as board_layout};
use winc_theme::RADIUS_ROW;

use super::node::{NodeStyle, draw_link, draw_node_card, truncate_text};
use super::{AgentColors, draw_dashed_rect, draw_icon, draw_rounded_border, now_ms};
use crate::app::agents::{AgentFilter, AgentTarget};
use crate::app::{App, Hover};

/// 绘制整个 Agent 看板标签页。
pub(in crate::view) fn draw_board(app: &mut App, frame: &mut Frame<'_>) {
    let area = app.layout.editor;
    let p = app.palette.clone();
    let colors = AgentColors::of(&p);
    frame.surface(area, colors.bg);

    let active_remote = app.agents.active_remote.clone();
    let (conn_state, counts) = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let saved = &app.state.agents.hc_workspaces;
        let has_local_root = app.editor.root().is_some();
        let counts = winc_agent::tree::counts(reg, |t| {
            if let Some(ref hc_ws) = active_remote {
                let (root_addr, _, cwd) = crate::app::agents::ownership::root_info(t, reg);
                if let Some(owner) =
                    crate::app::agents::ownership::resolve_hc_workspace_owner(
                        &root_addr,
                        &cwd,
                        saved,
                    )
                {
                    return owner == *hc_ws;
                }
                return winc_agent::machine_of(&root_addr) == Some(hc_ws.machine.as_str())
                    && crate::app::agents::ownership::posix_path_inside(
                        &cwd.to_string_lossy(),
                        &hc_ws.path,
                    );
            }
            !has_local_root || winc_agent::tree::is_local(&t.address)
        });
        (hub.state().clone(), counts)
    };
    let forest = app.agents_board_forest();

    // 顶栏筛选与启动按钮。
    let header = Rect::new(area.x, area.y, area.w, BOARD_HEADER_H.min(area.h));
    draw_header(app, frame, colors, header, counts);

    let mut body = Rect::new(
        area.x,
        header.bottom(),
        area.w,
        (area.h - header.h).max(0.0),
    );

    // 断线提示条（保留已有节点，不清空画面）。
    if matches!(conn_state, ConnectionState::Lost { .. }) {
        let banner = Rect::new(body.x, body.y, body.w, 30.0_f32.min(body.h));
        frame.rect_clipped(banner, 0.0, colors.warn_bg, body);
        frame.rect_clipped(
            Rect::new(banner.x, banner.bottom() - 1.0, banner.w, 1.0),
            0.0,
            colors.warn_border,
            body,
        );
        let font = Font::ui(app.fonts.ui_small);
        frame.text(
            font,
            (banner.x + 14.0, banner.y + 8.0 + super::small_ascent(app) * 0.7),
            t!("agents-disconnected"),
            colors.warn,
            banner,
        );
        body.y = banner.bottom();
        body.h = (body.h - banner.h).max(0.0);
    }

    app.agents.board_area = body;

    // 空态优先级：Missing / Incompatible / 未打开目录 / 无节点（全部看过 vs 完全空白）。
    match conn_state {
        ConnectionState::Missing => {
            draw_status_empty(
                app,
                frame,
                colors,
                body,
                t!("agents-missing-title"),
                t!("agents-missing-desc"),
                Some((t!("agents-recheck"), AgentTarget::Recheck)),
            );
            return;
        }
        ConnectionState::Incompatible { version } => {
            let desc = t!("agents-incompatible-desc", version = version);
            draw_status_empty(
                app,
                frame,
                colors,
                body,
                t!("agents-incompatible-title"),
                &desc,
                Some((t!("agents-recheck"), AgentTarget::Recheck)),
            );
            return;
        }
        _ => {}
    }

    if app.agents.active_remote.is_some() && forest.roots.is_empty() {
        draw_remote_workspace_empty(app, frame, colors, body);
        app.agents.content = (0.0, 0.0);
        return;
    }

    if app.editor.workspace.is_none() && forest.roots.is_empty() {
        crate::view::workspace::start::draw_start(app, frame, 0.0);
        return;
    }

    if forest.roots.is_empty() {
        if forest.hidden_seen > 0 {
            draw_all_seen_empty(app, frame, colors, body, forest.hidden_seen);
        } else {
            draw_first_launch_empty(app, frame, colors, body);
        }
        app.agents.content = (0.0, 0.0);
        return;
    }

    draw_forest(app, frame, colors, body, &forest);
}

fn draw_header(
    app: &mut App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    header: Rect,
    counts: winc_agent::Counts,
) {
    frame.rect_clipped(
        Rect::new(header.x, header.bottom() - 1.0, header.w, 1.0),
        0.0,
        colors.border,
        header,
    );
    let font = Font::ui(app.fonts.ui_small);
    let mut x = header.x + 12.0;
    let pill_h = 28.0;
    let pill_y = (header.y + (header.h - pill_h) / 2.0).round();

    if let Some(ref hc_ws) = app.agents.active_remote {
        let badge_text = format!("{} · {}", hc_ws.machine, hc_ws.folder_name());
        let bw = frame.measure(font, &badge_text) + 34.0;
        let brect = Rect::new(x, pill_y, bw, pill_h);
        frame.rect_clipped(brect, 7.0, colors.card, header);
        draw_rounded_border(frame, brect, 7.0, colors.border, header);
        super::draw_server_icon(
            frame,
            (brect.x + 13.0, brect.y + brect.h / 2.0),
            13.0,
            colors.muted,
            header,
        );
        frame.text(
            font,
            (brect.x + 25.0, brect.y + 6.0 + super::small_ascent(app) * 0.85),
            &badge_text,
            colors.text,
            header,
        );
        x = brect.right() + 8.0;
    }

    let filters = [
        (AgentFilter::All, t!("agents-filter-all", count = counts.all)),
        (AgentFilter::Need, t!("agents-filter-need", count = counts.need)),
        (
            AgentFilter::Running,
            t!("agents-filter-running", count = counts.running),
        ),
        (AgentFilter::Done, t!("agents-filter-done", count = counts.done)),
    ];
    for (filter, label) in filters {
        let w = frame.measure(font, &label) + 20.0;
        let rect = Rect::new(x, pill_y, w, pill_h);
        let active = app.agents.filter == filter;
        let target = AgentTarget::Filter(filter);
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        if active || hovered {
            frame.rect_clipped(rect, 7.0, colors.hover, header);
        }
        let color = if active { colors.text } else { colors.muted };
        frame.text(
            font,
            (rect.x + 10.0, rect.y + 6.0 + super::small_ascent(app) * 0.85),
            &label,
            color,
            header,
        );
        app.hits.agents.push((rect, target));
        x = rect.right() + 4.0;
    }

    // 右侧「启动 agent」按钮。
    let launch_label = t!("agents-launch");
    let launch_w = frame.measure(font, launch_label) + 26.0;
    let launch_rect = Rect::new((header.right() - 12.0 - launch_w).max(x + 8.0), pill_y, launch_w, pill_h);
    let launch_target = AgentTarget::LaunchMenu;
    let launch_hover = app.pointer.hover == Hover::Agent(launch_target.key());
    frame.rect_clipped(
        launch_rect,
        7.0,
        if launch_hover { colors.hover } else { colors.card },
        header,
    );
    draw_rounded_border(frame, launch_rect, 7.0, colors.border, header);
    frame.text(
        font,
        (
            launch_rect.x + 13.0,
            launch_rect.y + 6.0 + super::small_ascent(app) * 0.85,
        ),
        launch_label,
        colors.text,
        header,
    );
    app.hits.agents.push((launch_rect, launch_target));

    // 筛选输入框（按 `/` 触发）。
    if app.agents.query_open || !app.agents.query.text().is_empty() {
        let room = (launch_rect.x - 10.0 - x).max(0.0);
        if room >= 120.0 {
            let qrect = Rect::new(x + 6.0, pill_y, room.min(220.0), pill_h);
            frame.rect_clipped(qrect, 7.0, colors.card, header);
            draw_rounded_border(
                frame,
                qrect,
                7.0,
                if app.agents.query_open {
                    colors.accent
                } else {
                    colors.border
                },
                header,
            );
            let txt = if app.agents.query.text().is_empty() {
                t!("agents-filter-placeholder")
            } else {
                app.agents.query.text()
            };
            let color = if app.agents.query.text().is_empty() {
                colors.soft
            } else {
                colors.text
            };
            let shown = truncate_text(frame, font, txt, qrect.w - 16.0);
            frame.text(
                font,
                (qrect.x + 8.0, qrect.y + 6.0 + super::small_ascent(app) * 0.85),
                &shown,
                color,
                qrect,
            );
            app.hits.agents.push((qrect, AgentTarget::QueryField));
        }
    }
}

fn draw_forest(
    app: &mut App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    body: Rect,
    forest: &Forest,
) {
    let layout = board_layout(body, forest, app.agents.scroll, false);
    app.agents.content = layout.content;
    let now = now_ms();
    let scale = app.metrics.scale;
    let filter = app.agents.filter;
    let focused = app.agents.focused_address.as_deref();
    let hover = app.pointer.hover;

    let hub = app.agents_hub();
    let hub = hub.borrow();
    let reg = hub.registry();
    let wt_counts = crate::app::agents::changes::worktree_counts(reg, &hub.changes);

    // 若多个 agent 共用同一工作树，在画布顶部显示「共用目录」改动汇总条。
    let mut canvas_body = body;
    let members: Vec<_> = forest
        .nodes
        .iter()
        .filter_map(|n| reg.get(&n.address))
        .collect();
    let shared_badges =
        crate::app::agents::changes::shared_header_badges(&members, &hub.changes, &wt_counts);
    if !shared_badges.is_empty() {
        let strip = Rect::new(body.x, body.y, body.w, 28.0_f32.min(body.h));
        let sfont = Font::ui(app.fonts.ui_small);
        let mut sx = strip.x + 14.0;
        for badge in &shared_badges {
            let text = badge.label();
            let bw = frame.measure(sfont, &text) + 14.0;
            let brect = Rect::new(sx, strip.y + 4.0, bw, 20.0);
            frame.rect_clipped(brect, 5.0, colors.hover, strip);
            frame.text(
                sfont,
                (brect.x + 7.0, brect.y + super::small_ascent(app) + 3.0),
                &text,
                colors.ok,
                strip,
            );
            app.hits
                .agents
                .push((brect, AgentTarget::WorktreeChanges(badge.worktree.clone())));
            sx = brect.right() + 6.0;
        }
        canvas_body.y = strip.bottom();
        canvas_body.h = (canvas_body.h - strip.h).max(0.0);
    }

    // 先画连线，再画节点。
    for link in &layout.links {
        let child_node = &forest.nodes[link.child_index];
        let color = reg
            .get(&child_node.address)
            .map_or(colors.wire, |t| match t.state() {
                winc_agent::State::Working => colors.accent,
                winc_agent::State::Blocked(_) => colors.warn,
                winc_agent::State::Error => colors.err,
                _ => colors.wire,
            });
        draw_link(frame, link, color, canvas_body);
    }

    for &(idx, rect) in &layout.nodes {
        let node = &forest.nodes[idx];
        let Some(term) = reg.get(&node.address) else {
            continue;
        };
        let target = AgentTarget::Node(node.address.clone());
        let style = NodeStyle {
            compact: false,
            hovered: hover == Hover::Agent(target.key()),
            focused: focused == Some(node.address.as_str()),
            selected: false,
            dimmed: !filter.matches(term.state()),
            show_elapsed: true,
            scale,
        };
        let badge = crate::app::agents::changes::node_badge(term, &hub.changes, &wt_counts);
        let badge_hit = draw_node_card(
            app,
            frame,
            colors,
            rect,
            node,
            term,
            now,
            style,
            badge.as_ref(),
            canvas_body,
        );
        if rect.intersect(canvas_body).w > 0.0 && rect.intersect(canvas_body).h > 0.0 {
            app.hits.agents.push((rect, target));
        }
        if let Some(bhit) = badge_hit {
            app.hits
                .agents
                .push((bhit, AgentTarget::Changes(node.address.clone())));
        }
    }

    // 森林底部「展开/收起已看过的 N 个」。
    if forest.hidden_seen > 0 || app.agents.show_seen {
        let count = forest.hidden_seen;
        let label = if app.agents.show_seen {
            t!("agents-hide-seen", count = count)
        } else {
            t!("agents-show-seen", count = count)
        };
        let font = Font::ui(app.fonts.ui_small);
        let w = frame.measure(font, &label) + 22.0;
        let y = body.y + layout.content.1 - app.agents.scroll.1 + 8.0;
        let btn = Rect::new(body.x + 20.0 - app.agents.scroll.0, y, w, 28.0);
        let hovered = hover == Hover::Agent(AgentTarget::ShowSeen.key());
        if hovered {
            frame.rect_clipped(btn, RADIUS_ROW, colors.hover, body);
        }
        frame.text(
            font,
            (btn.x + 11.0, btn.y + 6.0 + super::small_ascent(app) * 0.85),
            &label,
            colors.muted,
            body,
        );
        app.hits.agents.push((btn, AgentTarget::ShowSeen));
    }
}

fn draw_status_empty(
    app: &mut App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    body: Rect,
    title: &str,
    desc: &str,
    button: Option<(&str, AgentTarget)>,
) {
    let cx = body.x + body.w / 2.0;
    let cy = body.y + body.h / 2.0 - 24.0;
    let title_font = Font::ui(app.fonts.ui + 6.0);
    let desc_font = Font::ui(app.fonts.ui);
    let tw = frame.measure(title_font, title);
    frame.text(title_font, (cx - tw / 2.0, cy), title, colors.text, body);
    let dw = frame.measure(desc_font, desc);
    frame.text(desc_font, (cx - dw / 2.0, cy + 30.0), desc, colors.muted, body);

    if let Some((label, target)) = button {
        let bw = frame.measure(desc_font, label) + 32.0;
        let btn = Rect::new((cx - bw / 2.0).round(), cy + 58.0, bw, 36.0);
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        frame.rect_clipped(
            btn,
            8.0,
            if hovered { colors.hover } else { colors.card },
            body,
        );
        draw_rounded_border(frame, btn, 8.0, colors.border, body);
        frame.text(
            desc_font,
            (btn.x + 16.0, btn.y + 9.0 + app.metrics.ui.ascent * 0.85),
            label,
            colors.text,
            body,
        );
        app.hits.agents.push((btn, target));
    }
}

fn draw_remote_workspace_empty(
    app: &mut App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    body: Rect,
) {
    let Some(hc_ws) = app.agents.active_remote.clone() else {
        return;
    };
    let cx = body.x + body.w / 2.0;
    let cy = body.y + body.h / 2.0 - 30.0;
    let title_font = Font::ui(app.fonts.ui + 6.0);
    let desc_font = Font::ui(app.fonts.ui);
    let title = t!(
        "agents-hc-empty-title",
        machine = hc_ws.machine.as_str(),
        folder = hc_ws.folder_name()
    );
    let desc = t!("agents-hc-empty-desc");
    let tw = frame.measure(title_font, &title);
    frame.text(title_font, (cx - tw / 2.0, cy), &title, colors.text, body);
    let dw = frame.measure(desc_font, desc);
    frame.text(desc_font, (cx - dw / 2.0, cy + 30.0), desc, colors.muted, body);

    let buttons = vec![
        (
            t!("agents-hc-new-shell").to_owned(),
            None,
            AgentTarget::HcWorkspaceNewTerminal(hc_ws.clone()),
        ),
        (
            t!("agents-launch-kind", name = "claude-code"),
            Some("claude"),
            AgentTarget::Launch("claude".to_owned()),
        ),
        (
            t!("agents-launch-kind", name = "codex"),
            Some("codex"),
            AgentTarget::Launch("codex".to_owned()),
        ),
    ];
    let by = cy + 60.0;
    let scale = app.metrics.scale;
    let widths: Vec<f32> = buttons
        .iter()
        .map(|(label, icon, _)| {
            frame.measure(desc_font, label) + if icon.is_some() { 50.0 } else { 32.0 }
        })
        .collect();
    let total_w: f32 = widths.iter().sum::<f32>() + (buttons.len().saturating_sub(1)) as f32 * 8.0;
    let mut bx = cx - total_w / 2.0;
    for (i, ((label, icon, target), w)) in buttons.into_iter().zip(widths).enumerate() {
        let btn = Rect::new(bx.round(), by, w, 38.0);
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        let fill = if i == 0 {
            if hovered { colors.accent } else { colors.text }
        } else if hovered {
            colors.hover
        } else {
            colors.card
        };
        let fg = if i == 0 { colors.bg } else { colors.text };
        frame.rect_clipped(btn, 9.0, fill, body);
        if i != 0 {
            draw_rounded_border(frame, btn, 9.0, colors.border, body);
        }
        let tx = if let Some(icon_kind) = icon {
            let icon_rect = Rect::new(btn.x + 12.0, btn.y + 10.0, 18.0, 18.0);
            draw_icon(frame, Some(icon_kind), icon_rect, scale, fg, body);
            icon_rect.right() + 8.0
        } else {
            btn.x + 16.0
        };
        frame.text(
            desc_font,
            (tx, btn.y + 10.0 + app.metrics.ui.ascent * 0.85),
            &label,
            fg,
            body,
        );
        app.hits.agents.push((btn, target));
        bx = btn.right() + 8.0;
    }
}

fn draw_all_seen_empty(
    app: &mut App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    body: Rect,
    hidden_seen: usize,
) {
    let title = t!("agents-empty-seen-title");
    let desc = t!("agents-empty-seen-desc", count = hidden_seen);
    let label = t!("agents-show-seen", count = hidden_seen);
    draw_status_empty(
        app,
        frame,
        colors,
        body,
        title,
        &desc,
        Some((&label, AgentTarget::ShowSeen)),
    );
}

fn draw_first_launch_empty(
    app: &mut App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    body: Rect,
) {
    let cx = body.x + body.w / 2.0;
    let top_y = (body.y + (body.h - 320.0).max(40.0) / 2.0).max(body.y + 24.0);
    let font_small = Font::ui(app.fonts.ui_small);
    let font_title = Font::ui(app.fonts.ui + 6.0);
    let font_desc = Font::ui(app.fonts.ui);

    // 虚线派发树示意。
    let lead = Rect::new(cx - 210.0, top_y, 180.0, 44.0);
    draw_dashed_rect(frame, lead, colors.ghost_border, body);
    frame.text(font_small, (lead.x + 12.0, lead.y + 18.0), t!("agents-ghost-lead"), colors.muted, body);
    frame.text(font_small, (lead.x + 12.0, lead.y + 34.0), t!("agents-ghost-lead-desc"), colors.soft, body);
    for (i, alpha) in [1.0, 0.65, 0.35].into_iter().enumerate() {
        let child = Rect::new(lead.right() + 36.0, top_y + i as f32 * 52.0, 180.0, 44.0);
        frame.with_opacity(alpha, |frame| {
            frame.rect_clipped(
                Rect::new(lead.right(), lead.y + 22.0, 18.0, 1.0),
                0.0,
                colors.wire,
                body,
            );
            frame.rect_clipped(
                Rect::new(lead.right() + 18.0, lead.y + 22.0, 1.0, child.y + 22.0 - (lead.y + 22.0)),
                0.0,
                colors.wire,
                body,
            );
            frame.rect_clipped(
                Rect::new(lead.right() + 18.0, child.y + 22.0, 18.0, 1.0),
                0.0,
                colors.wire,
                body,
            );
            draw_dashed_rect(frame, child, colors.ghost_border, body);
            frame.text(font_small, (child.x + 12.0, child.y + 18.0), t!("agents-ghost-child"), colors.muted, body);
            frame.text(font_small, (child.x + 12.0, child.y + 34.0), t!("agents-ghost-child-desc"), colors.soft, body);
        });
    }

    let folder = app
        .editor
        .workspace
        .as_ref()
        .and_then(|w| w.root.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let title = t!("agents-empty-title", folder = folder);
    let desc = t!("agents-empty-desc");
    let ty = top_y + 184.0;
    let tw = frame.measure(font_title, &title);
    frame.text(font_title, (cx - tw / 2.0, ty), &title, colors.text, body);
    let dw = frame.measure(font_desc, desc);
    frame.text(font_desc, (cx - dw / 2.0, ty + 28.0), desc, colors.muted, body);

    // 启动按钮。
    let cmds = app.available_agent_commands();
    let by = ty + 54.0;
    let scale = app.metrics.scale;
    if !cmds.is_empty() {
        let mut widths = Vec::with_capacity(cmds.len());
        let mut total_w = 0.0;
        for (i, item) in cmds.iter().enumerate() {
            let label = t!("agents-launch-kind", name = item.label.as_str());
            let w = frame.measure(font_desc, &label) + 50.0;
            widths.push((w, label));
            total_w += w + if i > 0 { 8.0 } else { 0.0 };
        }
        let mut bx = cx - total_w / 2.0;
        for (i, (item, (w, label))) in cmds.into_iter().zip(widths).enumerate() {
            let btn = Rect::new(bx.round(), by, w, 38.0);
            let target = AgentTarget::Launch(item.command);
            let hovered = app.pointer.hover == Hover::Agent(target.key());
            let fill = if i == 0 {
                if hovered { colors.accent } else { colors.text }
            } else if hovered {
                colors.hover
            } else {
                colors.card
            };
            let fg = if i == 0 { colors.bg } else { colors.text };
            frame.rect_clipped(btn, 9.0, fill, body);
            if i != 0 {
                draw_rounded_border(frame, btn, 9.0, colors.border, body);
            }
            let icon_rect = Rect::new(btn.x + 12.0, btn.y + 10.0, 18.0, 18.0);
            draw_icon(frame, item.icon, icon_rect, scale, fg, body);
            frame.text(
                font_desc,
                (icon_rect.right() + 8.0, btn.y + 10.0 + app.metrics.ui.ascent * 0.85),
                &label,
                fg,
                body,
            );
            app.hits.agents.push((btn, target));
            bx = btn.right() + 8.0;
        }
    }

    let hint = t!("agents-empty-hint");
    let hw = frame.measure(font_small, hint);
    frame.text(font_small, (cx - hw / 2.0, by + 56.0), hint, colors.soft, body);
}
