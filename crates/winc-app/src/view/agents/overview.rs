//! 「所有工作区」总览绘制：按工作区横向泳道展示全部正在运行与待处理的 agent 派发树。

use std::path::PathBuf;

use cpui_render::{Font, Frame, Rect};
use winc_agent::{State, TreeOptions};
use winc_i18n::t;
use winc_layout::agents::{BOARD_HEADER_H, LANE_LABEL_W, board as board_layout};
use winc_theme::{ISLAND_MARGIN, RADIUS_CARD, RADIUS_ROW};

use super::node::{NodeStyle, draw_link, draw_node_card, truncate_text};
use super::{AgentColors, draw_diff_badge, draw_rounded_border, now_ms, small_ascent};
use crate::app::agents::{AgentFilter, AgentTarget};
use crate::app::{App, Hover};

/// 单个泳道最小高度（逻辑像素）。
const LANE_MIN_H: f32 = 64.0;
/// 泳道上下内边距（逻辑像素）。
const LANE_PAD_Y: f32 = 10.0;
/// 工作区小徽章边长（逻辑像素）。
const LANE_TILE: f32 = 22.0;

/// 绘制「所有工作区」总览浮动岛卡片（盖住侧栏和编辑区，留出左侧工作区栏与底部状态栏）。
pub(in crate::view) fn draw_overview(app: &mut App, frame: &mut Frame<'_>) {
    let left = app.layout.rail.right() + ISLAND_MARGIN;
    let area = Rect::new(
        left,
        ISLAND_MARGIN,
        (app.layout.window.w - left - ISLAND_MARGIN).max(0.0),
        (app.layout.status.y - ISLAND_MARGIN).max(0.0),
    );
    let p = app.palette.clone();
    let colors = AgentColors::of(&p);
    frame.rect_clipped(area, RADIUS_CARD, colors.bg, area);
    draw_rounded_border(frame, area, RADIUS_CARD, colors.border, area);

    let ws_pairs = app.agents_rail_workspaces_canon();
    let mut lanes: Vec<(Option<PathBuf>, Vec<winc_agent::Terminal>)> = ws_pairs
        .iter()
        .map(|(ws, _)| (Some(ws.clone()), Vec::new()))
        .collect();
    let mut other: Vec<winc_agent::Terminal> = Vec::new();
    let machines = app.hc_all_machines();
    let hc_workspaces = app.state.agents.hc_workspaces.clone();
    let mut hc_ws_members: Vec<Vec<winc_agent::Terminal>> = vec![Vec::new(); hc_workspaces.len()];
    let mut machine_members: Vec<Vec<winc_agent::Terminal>> = vec![Vec::new(); machines.len()];

    let (candidates, counts) = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let cands: Vec<_> = reg
            .iter()
            .filter(|t| winc_agent::tree::is_candidate(t, reg.terminals()))
            .cloned()
            .collect();
        let counts = winc_agent::tree::counts(reg, |_| true);
        (cands, counts)
    };
    for term in candidates {
        if let Some(m) = term.machine() {
            let (root_addr, cwd) = {
                let hub = app.agents_hub();
                let hub = hub.borrow();
                let (r, _, c) = crate::app::agents::ownership::root_info(&term, hub.registry());
                (r, c)
            };
            if let Some(owner_ws) = crate::app::agents::ownership::resolve_hc_workspace_owner(
                &root_addr,
                &cwd,
                &hc_workspaces,
            ) && let Some(idx) = hc_workspaces.iter().position(|w| *w == owner_ws)
            {
                hc_ws_members[idx].push(term);
                continue;
            }
            if let Some(idx) = machines.iter().position(|(name, _)| name == m) {
                machine_members[idx].push(term);
            }
            continue;
        }
        if let Some(owner) = app.agent_owner_in(&term, &ws_pairs) {
            let c = crate::app::agents::ownership::canonical(&owner);
            if let Some(idx) = ws_pairs.iter().position(|(_, w)| *w == c) {
                lanes[idx].1.push(term);
            } else {
                other.push(term);
            }
        } else {
            other.push(term);
        }
    }
    if !other.is_empty() {
        lanes.push((None, other));
    }

    let header_h = BOARD_HEADER_H.min(area.h);
    let header = Rect::new(area.x, area.y, area.w, header_h);
    draw_overview_header(app, frame, colors, header, counts);

    let body = Rect::new(
        area.x + 1.0,
        header.bottom(),
        (area.w - 2.0).max(0.0),
        (area.h - header.h - 1.0).max(0.0),
    );
    app.agents.overview_area = body;

    let any_agents = lanes.iter().any(|(_, m)| !m.is_empty())
        || hc_ws_members.iter().any(|m| !m.is_empty())
        || machine_members.iter().any(|m| !m.is_empty());
    if !any_agents && machines.is_empty() && hc_workspaces.is_empty() {
        let font = Font::ui(app.fonts.ui + 1.0);
        let msg = t!("agents-overview-empty");
        let w = frame.measure(font, msg);
        frame.text(
            font,
            (body.x + (body.w - w) / 2.0, body.y + body.h / 2.0),
            msg,
            colors.muted,
            body,
        );
        app.agents.overview_content_h = 0.0;
        return;
    }

    let now = now_ms();
    let scale = app.metrics.scale;
    let filter = app.agents.filter;
    let hover = app.pointer.hover;
    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    let initials_font = Font::ui(app.fonts.initials);
    let ascent = app.metrics.ui.ascent;
    let s_ascent = small_ascent(app);

    let mut y = body.y - app.agents.overview_scroll;
    let content_start = y;

    let hub = app.agents_hub();
    let hub = hub.borrow();
    let reg = hub.registry();
    let wt_counts = crate::app::agents::changes::worktree_counts(reg, &hub.changes);

    for (owner, members) in lanes {
        let opts = TreeOptions {
            show_seen: app.agents.show_seen,
            open_address: None,
            seen: &app.agents.seen,
        };
        let forest = winc_agent::tree::build_subset(members.iter(), reg, &opts);
        if forest.roots.is_empty() {
            continue;
        }
        let member_refs: Vec<_> = members.iter().collect();
        let shared_badges = crate::app::agents::changes::shared_header_badges(
            &member_refs,
            &hub.changes,
            &wt_counts,
        );
        let min_lane_h = if !shared_badges.is_empty() {
            80.0
        } else {
            LANE_MIN_H
        };
        let tree_x = body.x + LANE_LABEL_W;
        let tree_w = (body.w - LANE_LABEL_W - 12.0).max(200.0);
        let probe = Rect::new(tree_x, y + LANE_PAD_Y, tree_w, 10_000.0);
        let bl = board_layout(probe, &forest, (0.0, 0.0), true);
        let lane_h = (bl.content.1 + LANE_PAD_Y * 2.0).max(min_lane_h);
        let lane_rect = Rect::new(body.x, y, body.w, lane_h);

        if lane_rect.intersect(body).h > 0.0 {
            let clip = body.intersect(lane_rect);
            let label_clip =
                Rect::new(body.x, lane_rect.y, (LANE_LABEL_W - 8.0).max(0.0), lane_rect.h)
                    .intersect(clip);
            let title = match &owner {
                Some(path) => path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_string_lossy().into_owned()),
                None => t!("agents-other-dirs").to_owned(),
            };

            // 左侧工作区名按钮（与设计稿 `.wn` 一致）。
            let label_rect = Rect::new(body.x + 6.0, y + LANE_PAD_Y, LANE_LABEL_W - 14.0, 34.0);
            let hovered_ws = owner.as_ref().is_some_and(|p| {
                hover == Hover::Agent(AgentTarget::Workspace(p.clone()).key())
            });
            if hovered_ws {
                frame.rect_clipped(label_rect, RADIUS_ROW, colors.hover, label_clip);
            }
            let tile_rect = Rect::new(
                label_rect.x + 8.0,
                (label_rect.y + (label_rect.h - LANE_TILE) / 2.0).round(),
                LANE_TILE,
                LANE_TILE,
            );
            let color_idx = owner.as_deref().map_or(0, |p| app.state.badge_color(p));
            let badge = app.palette.project_badge(&title, color_idx);
            frame.rect_clipped(tile_rect, 6.0, badge.background, label_clip);
            let iw = frame.measure(initials_font, &badge.initials);
            frame.text(
                initials_font,
                (
                    tile_rect.x + (tile_rect.w - iw) / 2.0,
                    tile_rect.y + (tile_rect.h + s_ascent * 0.72) / 2.0,
                ),
                &badge.initials,
                badge.text,
                label_clip,
            );
            let name_x = tile_rect.right() + 9.0;
            let shown_title =
                truncate_text(frame, ui_font, &title, (label_rect.right() - name_x - 6.0).max(0.0));
            frame.text(
                ui_font,
                (name_x, label_rect.y + (label_rect.h + ascent * 0.72) / 2.0),
                &shown_title,
                if hovered_ws { colors.accent } else { colors.text },
                label_clip,
            );
            if let Some(ws) = owner.clone() {
                app.hits
                    .agents
                    .push((label_rect.intersect(label_clip), AgentTarget::Workspace(ws)));
            }

            // 共用目录改动汇总（若有），严格裁剪在左列内，宽度不足时自动折成两行。
            if let Some(sb) = shared_badges.first() {
                let by = label_rect.bottom() + 4.0;
                if by + 16.0 <= lane_rect.bottom() {
                    let max_w = (label_rect.w - 12.0).max(0.0);
                    let wraps = sb.shared && super::measure_diff_badge(app, frame, sb) > max_w;
                    let (bw, bh) = if wraps {
                        let mut first_line = sb.clone();
                        first_line.shared = false;
                        let w1 = draw_diff_badge(
                            app,
                            frame,
                            colors,
                            label_rect.x + 8.0,
                            by + s_ascent,
                            &first_line,
                            label_clip,
                        );
                        let shared_label = t!("agents-changes-shared");
                        let w2 = frame.measure(small_font, shared_label);
                        if by + 15.0 + 16.0 <= lane_rect.bottom() {
                            frame.text(
                                small_font,
                                (label_rect.x + 8.0, by + 15.0 + s_ascent),
                                shared_label,
                                colors.soft,
                                label_clip,
                            );
                        }
                        (w1.max(w2), 32.0)
                    } else {
                        let w = draw_diff_badge(
                            app,
                            frame,
                            colors,
                            label_rect.x + 8.0,
                            by + s_ascent,
                            sb,
                            label_clip,
                        );
                        (w, 18.0)
                    };
                    let hit = Rect::new(label_rect.x + 4.0, by, bw + 8.0, bh).intersect(label_clip);
                    if hit.w > 0.0 && hit.h > 0.0 {
                        app.hits
                            .agents
                            .push((hit, AgentTarget::WorktreeChanges(sb.worktree.clone())));
                    }
                }
            }

            // 右侧紧凑派发树。
            for link in &bl.links {
                let child = &forest.nodes[link.child_index];
                let color = reg
                    .get(&child.address)
                    .map_or(colors.wire, |t| match t.state() {
                        State::Working => colors.accent,
                        State::Blocked(_) => colors.warn,
                        State::Error => colors.err,
                        _ => colors.wire,
                    });
                draw_link(frame, link, color, clip);
            }
            for &(idx, rect) in &bl.nodes {
                let node = &forest.nodes[idx];
                let Some(term) = reg.get(&node.address) else {
                    continue;
                };
                let target = AgentTarget::OpenAgent {
                    root: owner.clone(),
                    address: node.address.clone(),
                };
                let style = NodeStyle {
                    compact: true,
                    hovered: hover == Hover::Agent(target.key()),
                    focused: false,
                    selected: false,
                    dimmed: !filter.matches(term.state()),
                    show_elapsed: true,
                    scale,
                };
                let nbadge =
                    crate::app::agents::changes::node_badge(term, &hub.changes, &wt_counts);
                let badge_hit = draw_node_card(
                    app,
                    frame,
                    colors,
                    rect,
                    node,
                    term,
                    now,
                    style,
                    nbadge.as_ref(),
                    clip,
                );
                let vis = rect.intersect(clip);
                if vis.w > 0.0 && vis.h > 0.0 {
                    app.hits.agents.push((vis, target));
                }
                if let Some(bhit) = badge_hit {
                    let bvis = bhit.intersect(clip);
                    if bvis.w > 0.0 && bvis.h > 0.0 {
                        app.hits
                            .agents
                            .push((bvis, AgentTarget::Changes(node.address.clone())));
                    }
                }
            }

            // 泳道底部分隔线。
            frame.rect_clipped(
                Rect::new(body.x, lane_rect.bottom() - 1.0, body.w, 1.0),
                0.0,
                colors.border,
                body,
            );
        }
        y += lane_h;
    }

    // 远端 HC 机器与远端工作区泳道分组。
    if !machines.is_empty() || !hc_workspaces.is_empty() {
        let section_h = 30.0;
        let sec_rect = Rect::new(body.x, y, body.w, section_h);
        if sec_rect.intersect(body).h > 0.0 {
            let clip = body.intersect(sec_rect);
            super::draw_server_icon(frame, (body.x + 18.0, y + section_h / 2.0), 13.0, colors.soft, clip);
            frame.text(
                small_font,
                (body.x + 31.0, y + (section_h + s_ascent * 0.72) / 2.0),
                t!("agents-hc-machines-title"),
                colors.soft,
                clip,
            );
            frame.rect_clipped(
                Rect::new(body.x, sec_rect.bottom() - 1.0, body.w, 1.0),
                0.0,
                colors.border,
                body,
            );
        }
        y += section_h;

        // 先渲染已固定的 HC 远端工作区泳道。
        for (hc_ws, members) in hc_workspaces.iter().zip(hc_ws_members) {
            let opts = TreeOptions {
                show_seen: app.agents.show_seen,
                open_address: None,
                seen: &app.agents.seen,
            };
            let forest = winc_agent::tree::build_subset(members.iter(), reg, &opts);
            let tree_x = body.x + LANE_LABEL_W;
            let tree_w = (body.w - LANE_LABEL_W - 12.0).max(200.0);
            let probe = Rect::new(tree_x, y + LANE_PAD_Y, tree_w, 10_000.0);
            let bl = (!forest.roots.is_empty())
                .then(|| board_layout(probe, &forest, (0.0, 0.0), true));
            let lane_h = bl
                .as_ref()
                .map_or(72.0, |b| (b.content.1 + LANE_PAD_Y * 2.0).max(72.0));
            let lane_rect = Rect::new(body.x, y, body.w, lane_h);

            if lane_rect.intersect(body).h > 0.0 {
                let clip = body.intersect(lane_rect);
                let label_clip =
                    Rect::new(body.x, lane_rect.y, (LANE_LABEL_W - 8.0).max(0.0), lane_rect.h)
                        .intersect(clip);
                let label_rect = Rect::new(body.x + 6.0, y + LANE_PAD_Y, LANE_LABEL_W - 14.0, 32.0);
                let ws_target = AgentTarget::HcWorkspace(hc_ws.clone());
                let hovered_ws = hover == Hover::Agent(ws_target.key());
                if hovered_ws {
                    frame.rect_clipped(label_rect, RADIUS_ROW, colors.hover, label_clip);
                }
                let title = hc_ws.folder_name();
                let seed_path =
                    std::path::PathBuf::from(format!("hc://{}{}", hc_ws.machine, hc_ws.path));
                let badge = app
                    .palette
                    .project_badge(title, app.state.badge_color(&seed_path));
                let tile_rect = Rect::new(
                    label_rect.x + 8.0,
                    (label_rect.y + (label_rect.h - LANE_TILE) / 2.0).round(),
                    LANE_TILE,
                    LANE_TILE,
                );
                frame.rect_clipped(tile_rect, 6.0, badge.background, label_clip);
                draw_rounded_border(frame, tile_rect, 6.0, colors.border, label_clip);
                let iw = frame.measure(initials_font, &badge.initials);
                frame.text(
                    initials_font,
                    (
                        tile_rect.x + (tile_rect.w - iw) / 2.0,
                        tile_rect.y + (tile_rect.h + s_ascent * 0.72) / 2.0,
                    ),
                    &badge.initials,
                    badge.text,
                    label_clip,
                );
                let name_x = tile_rect.right() + 9.0;
                let shown_title = truncate_text(
                    frame,
                    ui_font,
                    title,
                    (label_rect.right() - name_x - 6.0).max(0.0),
                );
                frame.text(
                    ui_font,
                    (name_x, label_rect.y + (label_rect.h + ascent * 0.72) / 2.0),
                    &shown_title,
                    if hovered_ws { colors.accent } else { colors.text },
                    label_clip,
                );
                let hit = label_rect.intersect(label_clip);
                if hit.w > 0.0 && hit.h > 0.0 {
                    app.hits.agents.push((hit, ws_target));
                }

                let meta = machines
                    .iter()
                    .find(|(n, _)| n == &hc_ws.machine)
                    .and_then(|(_, m)| m.as_ref());
                let dot_color = match meta.map(|m| &m.state) {
                    Some(winc_agent::MachineState::Connected) => colors.ok,
                    Some(winc_agent::MachineState::Connecting) => colors.accent,
                    Some(winc_agent::MachineState::NeedsLogin) => colors.warn,
                    Some(winc_agent::MachineState::Unreachable) => colors.err,
                    _ => colors.soft,
                };
                let sy = label_rect.bottom() + 4.0;
                frame.rect_clipped(
                    Rect::new(label_rect.x + 10.0, sy + 4.0, 6.0, 6.0),
                    3.0,
                    dot_color,
                    label_clip,
                );
                let shown_machine = truncate_text(
                    frame,
                    small_font,
                    &hc_ws.machine,
                    (label_rect.right() - (label_rect.x + 21.0) - 4.0).max(0.0),
                );
                frame.text(
                    small_font,
                    (label_rect.x + 21.0, sy + s_ascent),
                    &shown_machine,
                    colors.muted,
                    label_clip,
                );

                if let Some(bl) = bl {
                    for link in &bl.links {
                        let child = &forest.nodes[link.child_index];
                        let color = reg
                            .get(&child.address)
                            .map_or(colors.wire, |t| match t.state() {
                                State::Working => colors.accent,
                                State::Blocked(_) => colors.warn,
                                State::Error => colors.err,
                                _ => colors.wire,
                            });
                        draw_link(frame, link, color, clip);
                    }
                    for &(idx, rect) in &bl.nodes {
                        let node = &forest.nodes[idx];
                        let Some(term) = reg.get(&node.address) else {
                            continue;
                        };
                        let target = AgentTarget::OpenAgent {
                            root: None,
                            address: node.address.clone(),
                        };
                        let style = NodeStyle {
                            compact: true,
                            hovered: hover == Hover::Agent(target.key()),
                            focused: false,
                            selected: false,
                            dimmed: !filter.matches(term.state()),
                            show_elapsed: true,
                            scale,
                        };
                        draw_node_card(app, frame, colors, rect, node, term, now, style, None, clip);
                        let vis = rect.intersect(clip);
                        if vis.w > 0.0 && vis.h > 0.0 {
                            app.hits.agents.push((vis, target));
                        }
                    }
                } else {
                    let empty_label = t!("agents-hc-lane-empty");
                    let ey = y + (lane_h + s_ascent * 0.72) / 2.0;
                    frame.text(small_font, (tree_x, ey), empty_label, colors.soft, clip);
                    let btn_label = t!("agents-hc-new-shell");
                    let btn_target = AgentTarget::HcWorkspaceNewTerminal(hc_ws.clone());
                    let bx = tree_x + frame.measure(small_font, empty_label) + 14.0;
                    let bw = frame.measure(small_font, btn_label) + 20.0;
                    let brect = Rect::new(bx, (y + (lane_h - 26.0) / 2.0).round(), bw, 26.0);
                    let bhover = hover == Hover::Agent(btn_target.key());
                    frame.rect_clipped(
                        brect,
                        6.0,
                        if bhover { colors.hover } else { colors.card },
                        clip,
                    );
                    draw_rounded_border(frame, brect, 6.0, colors.border, clip);
                    frame.text(
                        small_font,
                        (brect.x + 10.0, brect.y + (brect.h + s_ascent * 0.72) / 2.0),
                        btn_label,
                        colors.text,
                        clip,
                    );
                    let vis = brect.intersect(clip);
                    if vis.w > 0.0 && vis.h > 0.0 {
                        app.hits.agents.push((vis, btn_target));
                    }
                }

                frame.rect_clipped(
                    Rect::new(body.x, lane_rect.bottom() - 1.0, body.w, 1.0),
                    0.0,
                    colors.border,
                    body,
                );
            }
            y += lane_h;
        }

        // 再渲染未归入已固定远端工作区的机器泳道（若该机器尚无已固定目录则始终显示）。
        for ((name, meta), members) in machines.into_iter().zip(machine_members) {
            let has_pinned = hc_workspaces.iter().any(|w| w.machine == name);
            if has_pinned && members.is_empty() {
                continue;
            }
            let opts = TreeOptions {
                show_seen: app.agents.show_seen,
                open_address: None,
                seen: &app.agents.seen,
            };
            let forest = winc_agent::tree::build_subset(members.iter(), reg, &opts);
            let tree_x = body.x + LANE_LABEL_W;
            let tree_w = (body.w - LANE_LABEL_W - 12.0).max(200.0);
            let probe = Rect::new(tree_x, y + LANE_PAD_Y, tree_w, 10_000.0);
            let bl = (!forest.roots.is_empty())
                .then(|| board_layout(probe, &forest, (0.0, 0.0), true));
            let lane_h = bl
                .as_ref()
                .map_or(72.0, |b| (b.content.1 + LANE_PAD_Y * 2.0).max(72.0));
            let lane_rect = Rect::new(body.x, y, body.w, lane_h);

            if lane_rect.intersect(body).h > 0.0 {
                let clip = body.intersect(lane_rect);
                let label_clip =
                    Rect::new(body.x, lane_rect.y, (LANE_LABEL_W - 8.0).max(0.0), lane_rect.h)
                        .intersect(clip);
                let label_rect = Rect::new(body.x + 6.0, y + LANE_PAD_Y, LANE_LABEL_W - 14.0, 32.0);
                let machine_target = AgentTarget::Machine(name.clone());
                let hovered_m = hover == Hover::Agent(machine_target.key());
                if hovered_m {
                    frame.rect_clipped(label_rect, RADIUS_ROW, colors.hover, label_clip);
                }
                let tile_rect = Rect::new(
                    label_rect.x + 8.0,
                    (label_rect.y + (label_rect.h - LANE_TILE) / 2.0).round(),
                    LANE_TILE,
                    LANE_TILE,
                );
                frame.rect_clipped(tile_rect, 6.0, colors.card, label_clip);
                draw_rounded_border(frame, tile_rect, 6.0, colors.border, label_clip);
                let mono = crate::app::agents::machines::machine_monogram(&name);
                let iw = frame.measure(initials_font, &mono);
                frame.text(
                    initials_font,
                    (
                        tile_rect.x + (tile_rect.w - iw) / 2.0,
                        tile_rect.y + (tile_rect.h + s_ascent * 0.72) / 2.0,
                    ),
                    &mono,
                    colors.muted,
                    label_clip,
                );
                let name_x = tile_rect.right() + 9.0;
                let shown_name = truncate_text(
                    frame,
                    ui_font,
                    &name,
                    (label_rect.right() - name_x - 6.0).max(0.0),
                );
                frame.text(
                    ui_font,
                    (name_x, label_rect.y + (label_rect.h + ascent * 0.72) / 2.0),
                    &shown_name,
                    if hovered_m { colors.accent } else { colors.text },
                    label_clip,
                );
                let hit = label_rect.intersect(label_clip);
                if hit.w > 0.0 && hit.h > 0.0 {
                    app.hits.agents.push((hit, machine_target));
                }

                // 第二行：状态圆点 + 状态词。
                if let Some(m) = &meta {
                    let (word, tone) =
                        crate::app::agents::machines::machine_state_display(&m.state);
                    let dot_color = match tone {
                        crate::app::agents::machines::HcMachineTone::Ok => colors.ok,
                        crate::app::agents::machines::HcMachineTone::Accent => colors.accent,
                        crate::app::agents::machines::HcMachineTone::Warn => colors.warn,
                        crate::app::agents::machines::HcMachineTone::Err => colors.err,
                        crate::app::agents::machines::HcMachineTone::Muted => colors.soft,
                    };
                    let sy = label_rect.bottom() + 4.0;
                    frame.rect_clipped(
                        Rect::new(label_rect.x + 10.0, sy + 4.0, 6.0, 6.0),
                        3.0,
                        dot_color,
                        label_clip,
                    );
                    let shown_status = truncate_text(
                        frame,
                        small_font,
                        &word,
                        (label_rect.right() - (label_rect.x + 21.0) - 4.0).max(0.0),
                    );
                    frame.text(
                        small_font,
                        (label_rect.x + 21.0, sy + s_ascent),
                        &shown_status,
                        colors.muted,
                        label_clip,
                    );
                }

                // 右侧：派发树或空态操作按钮。
                if let Some(bl) = bl {
                    for link in &bl.links {
                        let child = &forest.nodes[link.child_index];
                        let color = reg
                            .get(&child.address)
                            .map_or(colors.wire, |t| match t.state() {
                                State::Working => colors.accent,
                                State::Blocked(_) => colors.warn,
                                State::Error => colors.err,
                                _ => colors.wire,
                            });
                        draw_link(frame, link, color, clip);
                    }
                    for &(idx, rect) in &bl.nodes {
                        let node = &forest.nodes[idx];
                        let Some(term) = reg.get(&node.address) else {
                            continue;
                        };
                        let target = AgentTarget::OpenAgent {
                            root: None,
                            address: node.address.clone(),
                        };
                        let style = NodeStyle {
                            compact: true,
                            hovered: hover == Hover::Agent(target.key()),
                            focused: false,
                            selected: false,
                            dimmed: !filter.matches(term.state()),
                            show_elapsed: true,
                            scale,
                        };
                        draw_node_card(app, frame, colors, rect, node, term, now, style, None, clip);
                        let vis = rect.intersect(clip);
                        if vis.w > 0.0 && vis.h > 0.0 {
                            app.hits.agents.push((vis, target));
                        }
                    }
                } else {
                    let needs_login = meta
                        .as_ref()
                        .is_some_and(|m| m.state == winc_agent::MachineState::NeedsLogin);
                    let empty_label = t!("agents-hc-lane-empty");
                    let ey = y + (lane_h + s_ascent * 0.72) / 2.0;
                    frame.text(small_font, (tree_x, ey), empty_label, colors.soft, clip);
                    let (btn_label, btn_target) = if needs_login {
                        (t!("agents-hc-login"), AgentTarget::MachineLogin(name.clone()))
                    } else {
                        (
                            t!("agents-hc-new-shell"),
                            AgentTarget::MachineNewTerminal(name.clone()),
                        )
                    };
                    let bx = tree_x + frame.measure(small_font, empty_label) + 14.0;
                    let bw = frame.measure(small_font, btn_label) + 20.0;
                    let brect = Rect::new(bx, (y + (lane_h - 26.0) / 2.0).round(), bw, 26.0);
                    let bhover = hover == Hover::Agent(btn_target.key());
                    frame.rect_clipped(
                        brect,
                        6.0,
                        if bhover { colors.hover } else { colors.card },
                        clip,
                    );
                    draw_rounded_border(frame, brect, 6.0, colors.border, clip);
                    frame.text(
                        small_font,
                        (brect.x + 10.0, brect.y + (brect.h + s_ascent * 0.72) / 2.0),
                        btn_label,
                        colors.text,
                        clip,
                    );
                    let vis = brect.intersect(clip);
                    if vis.w > 0.0 && vis.h > 0.0 {
                        app.hits.agents.push((vis, btn_target));
                    }
                }

                frame.rect_clipped(
                    Rect::new(body.x, lane_rect.bottom() - 1.0, body.w, 1.0),
                    0.0,
                    colors.border,
                    body,
                );
            }
            y += lane_h;
        }
    }

    app.agents.overview_content_h = (y - content_start + 8.0).max(0.0);
}

fn draw_overview_header(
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
    let title_font = Font::ui(app.fonts.ui + 2.0);
    let small_font = Font::ui(app.fonts.ui_small);
    let s_ascent = small_ascent(app);
    let mut x = header.x + 16.0;
    let title = t!("agents-all-workspaces");
    frame.text(
        title_font,
        (x, header.y + (header.h + app.metrics.ui.ascent * 0.72) / 2.0),
        title,
        colors.text,
        header,
    );
    x += frame.measure(title_font, title) + 18.0;

    let filters = [
        (AgentFilter::All, t!("agents-filter-all", count = counts.all)),
        (AgentFilter::Need, t!("agents-filter-need", count = counts.need)),
        (
            AgentFilter::Running,
            t!("agents-filter-running", count = counts.running),
        ),
        (AgentFilter::Done, t!("agents-filter-done", count = counts.done)),
    ];
    let pill_h = 28.0;
    let pill_y = (header.y + (header.h - pill_h) / 2.0).round();
    for (filter, label) in filters {
        let w = frame.measure(small_font, &label) + 20.0;
        let rect = Rect::new(x, pill_y, w, pill_h);
        let active = app.agents.filter == filter;
        let target = AgentTarget::Filter(filter);
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        if active || hovered {
            frame.rect_clipped(rect, 7.0, colors.hover, header);
        }
        frame.text(
            small_font,
            (rect.x + 10.0, rect.y + (rect.h + s_ascent * 0.72) / 2.0),
            &label,
            if active { colors.text } else { colors.muted },
            header,
        );
        app.hits.agents.push((rect, target));
        x = rect.right() + 4.0;
    }

    // 右侧「+ HC 主机」按钮。
    let add_label = t!("agents-hc-add-btn-short");
    let add_w = frame.measure(small_font, add_label) + 20.0;
    let add_x = (header.right() - 12.0 - add_w).max(x + 8.0);
    if add_x + add_w <= header.right() - 4.0 {
        let add_rect = Rect::new(add_x, pill_y, add_w, pill_h);
        let add_target = AgentTarget::HcMachineAdd;
        let add_hover = app.pointer.hover == Hover::Agent(add_target.key());
        frame.rect_clipped(
            add_rect,
            7.0,
            if add_hover { colors.hover } else { colors.card },
            header,
        );
        draw_rounded_border(frame, add_rect, 7.0, colors.border, header);
        frame.text(
            small_font,
            (add_rect.x + 10.0, add_rect.y + (add_rect.h + s_ascent * 0.72) / 2.0),
            add_label,
            colors.text,
            header,
        );
        app.hits.agents.push((add_rect, add_target));
    }
}
