//! 侧栏 Agent 列表绘制：对照原型 `prototypes/noel-agent-list.html` 的 `.sidebar` 区域。

use std::path::PathBuf;

use cpui_render::{Color, Font, Frame, Rect};
use winc_agent::{ConnectionState, State, Terminal, TreeOptions};
use winc_i18n::t;
use winc_layout::agents::{SIDEBAR_FOLD_H, SIDEBAR_GROUP_H, SIDEBAR_ROW_H};
use winc_layout::scrollbar_thumb;
use winc_theme::TOP_BAR_END;

use super::{
    AgentColors, draw_diff_nums, draw_icon, draw_rounded_border, draw_status_mark, format_elapsed,
    measure_diff_nums, now_ms, small_ascent, state_word, truncate_text,
};
use crate::app::agents::{AgentScope, AgentTarget};
use crate::app::{App, Focus, Hover, ScrollArea};

/// 一个侧栏分组的数据。
struct SidebarGroup {
    key: String,
    title: String,
    owner_root: Option<PathBuf>,
    remote_dot: Option<Color>,
    diff_badge: Option<crate::app::agents::changes::ChangesBadge>,
    members: Vec<Terminal>,
    /// 远程主机范围下允许直接展示存活的普通 shell（与 `machines.rs` 一致）。
    include_live_shells: bool,
}

/// 扁平化统计一棵树中所有节点及其待处理数。
fn count_subtree(forest: &winc_agent::Forest, idx: usize, reg: &winc_agent::Registry) -> (usize, usize) {
    let mut total = 0usize;
    let mut need = 0usize;
    for &c in &forest.nodes[idx].children {
        total += 1;
        if reg
            .get(&forest.nodes[c].address)
            .is_some_and(|t| t.state().needs_attention())
        {
            need += 1;
        }
        let (ct, cn) = count_subtree(forest, c, reg);
        total += ct;
        need += cn;
    }
    (total, need)
}

fn subtree_contains(forest: &winc_agent::Forest, idx: usize, target: &str) -> bool {
    if forest.nodes[idx].address == target {
        return true;
    }
    forest.nodes[idx]
        .children
        .iter()
        .any(|&c| subtree_contains(forest, c, target))
}

fn subtree_size(forest: &winc_agent::Forest, idx: usize) -> usize {
    1 + forest.nodes[idx]
        .children
        .iter()
        .map(|&c| subtree_size(forest, c))
        .sum::<usize>()
}

/// 绘制整个侧栏 Agent 视图（模式栏以下）。
pub(in crate::view) fn draw_agents_sidebar(app: &mut App, frame: &mut Frame<'_>) {
    let sidebar = app.layout.sidebar;
    let clip = sidebar;
    let p = app.palette.clone();
    let colors = AgentColors::of(&p);
    let mut y = TOP_BAR_END;

    // 1. 范围标题 + 右侧 `+` 启动按钮。
    let scope_h = 30.0;
    let scope_rect = Rect::new(sidebar.x, y, sidebar.w, scope_h);
    let scope_title = scope_title(app);
    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    let ascent = app.metrics.ui.ascent;
    let s_ascent = small_ascent(app);
    let plus_size = 26.0;
    let plus_rect = Rect::new(
        (sidebar.right() - 8.0 - plus_size).round(),
        (scope_rect.y + (scope_h - plus_size) / 2.0 - 1.0).round(),
        plus_size,
        plus_size,
    );
    let title_max = (plus_rect.x - 8.0 - (sidebar.x + 12.0)).max(0.0);
    let shown_scope = truncate_text(frame, ui_font, &scope_title, title_max);
    frame.text(
        ui_font,
        (sidebar.x + 12.0, scope_rect.y + (scope_h + ascent * 0.72) / 2.0 - 1.0),
        &shown_scope,
        colors.text,
        clip,
    );
    // 稍微加粗模拟 600 字重。
    frame.text(
        ui_font,
        (sidebar.x + 12.4, scope_rect.y + (scope_h + ascent * 0.72) / 2.0 - 1.0),
        &shown_scope,
        colors.text,
        clip,
    );
    let launch_target = AgentTarget::LaunchMenu;
    let launch_hover = app.pointer.hover == Hover::Agent(launch_target.key());
    if launch_hover {
        frame.rect_clipped(plus_rect, 7.0, colors.hover, clip);
    }
    crate::icons::plus(
        frame,
        (plus_rect.x + plus_rect.w / 2.0, plus_rect.y + plus_rect.h / 2.0),
        10.5,
        if launch_hover { colors.text } else { colors.muted },
        clip,
    );
    app.hits.agents.push((plus_rect.intersect(clip), launch_target));
    y += scope_h + 2.0;

    let conn_state = app.agents_hub().borrow().state().clone();
    // 断线提示条。
    if matches!(conn_state, ConnectionState::Lost { .. }) {
        let banner = Rect::new(sidebar.x + 10.0, y, (sidebar.w - 20.0).max(0.0), 26.0);
        frame.rect_clipped(banner, 6.0, colors.warn_bg, clip);
        draw_rounded_border(frame, banner, 6.0, colors.warn_border, clip);
        let msg = truncate_text(frame, small_font, t!("agents-disconnected"), (banner.w - 16.0).max(0.0));
        frame.text(
            small_font,
            (banner.x + 8.0, banner.y + (banner.h + s_ascent * 0.72) / 2.0),
            &msg,
            colors.warn,
            clip,
        );
        y += 32.0;
    }

    // 缺失 / 版本过旧空态。
    if matches!(
        conn_state,
        ConnectionState::Missing | ConnectionState::Incompatible { .. }
    ) {
        app.agents.query_rect = Rect::default();
        app.agents.sidebar_area = Rect::new(sidebar.x, y, sidebar.w, (sidebar.bottom() - y).max(0.0));
        app.agents.sidebar_content_h = 0.0;
        let (title, desc) = match conn_state {
            ConnectionState::Missing => (t!("agents-missing-title"), t!("agents-missing-desc").to_owned()),
            ConnectionState::Incompatible { version } => (
                t!("agents-incompatible-title"),
                t!("agents-incompatible-desc", version = version),
            ),
            _ => unreachable!(),
        };
        let cy = y + 64.0;
        let tw = frame.measure(ui_font, title);
        frame.text(ui_font, (sidebar.x + (sidebar.w - tw) / 2.0, cy), title, colors.text, clip);
        let shown_desc = truncate_text(frame, small_font, &desc, (sidebar.w - 28.0).max(0.0));
        let dw = frame.measure(small_font, &shown_desc);
        frame.text(
            small_font,
            (sidebar.x + (sidebar.w - dw) / 2.0, cy + 24.0),
            &shown_desc,
            colors.muted,
            clip,
        );
        let label = t!("agents-recheck");
        let bw = frame.measure(small_font, label) + 24.0;
        let btn = Rect::new((sidebar.x + (sidebar.w - bw) / 2.0).round(), cy + 48.0, bw, 28.0);
        let target = AgentTarget::Recheck;
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        frame.rect_clipped(btn, 7.0, if hovered { colors.hover } else { colors.card }, clip);
        draw_rounded_border(frame, btn, 7.0, colors.edge, clip);
        frame.text(
            small_font,
            (btn.x + 12.0, btn.y + (btn.h + s_ascent * 0.72) / 2.0),
            label,
            colors.text,
            clip,
        );
        app.hits.agents.push((btn.intersect(clip), target));
        return;
    }

    // 2. 等待处理跳转条（.jump）。
    let waiting = app.agents_waiting_count();
    if waiting > 0 {
        let jump = Rect::new(sidebar.x + 10.0, y, (sidebar.w - 20.0).max(0.0), 32.0);
        let target = AgentTarget::JumpWaiting;
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        let bg = if hovered {
            colors.warn_bg.mix(colors.warn, if p.dark { 0.08 } else { 0.06 })
        } else {
            colors.warn_bg
        };
        frame.rect_clipped(jump, 7.0, bg, clip);
        draw_rounded_border(frame, jump, 7.0, colors.warn_border, clip);
        let turn = 0.0;
        draw_status_mark(
            frame,
            State::Blocked(None),
            (jump.x + 17.0, jump.y + jump.h / 2.0),
            14.0,
            turn,
            colors,
            clip,
        );
        let label = t!("agents-status-waiting", count = waiting);
        frame.text(
            ui_font,
            (jump.x + 30.0, jump.y + (jump.h + ascent * 0.72) / 2.0),
            &label,
            colors.warn,
            clip,
        );
        crate::icons::chevron(
            frame,
            (jump.right() - 14.0, jump.y + jump.h / 2.0),
            6.5,
            crate::icons::Direction::Right,
            colors.warn,
            clip,
        );
        app.hits.agents.push((jump.intersect(clip), target));
        y += jump.h + 8.0;
    }

    // 3. 筛选输入框（.q）。
    let q_rect = Rect::new(sidebar.x + 10.0, y, (sidebar.w - 20.0).max(0.0), 28.0);
    app.agents.query_rect = q_rect.intersect(clip);
    let mut query_field = std::mem::take(&mut app.agents.query);
    let placeholder = t!("agents-sidebar-filter-placeholder");
    let focused = app.focus == Focus::AgentQuery;
    let q_bg = if p.dark {
        Color::hex(0x1B1B1C)
    } else {
        p.sidebar_bg.mix(Color::hex(0x000000), 0.04)
    };
    frame.rect_clipped(q_rect, 7.0, q_bg, clip);
    draw_rounded_border(
        frame,
        q_rect,
        7.0,
        if focused { colors.wire } else { colors.border },
        clip,
    );
    crate::icons::magnifier(
        frame,
        (q_rect.x + 14.0, q_rect.y + q_rect.h / 2.0),
        colors.soft,
        q_rect,
    );
    let text_area = Rect::new(q_rect.x + 26.0, q_rect.y, (q_rect.w - 32.0).max(0.0), q_rect.h);
    let caret = crate::view::draw_bar_field(app, frame, text_area, &mut query_field, placeholder, focused);
    if focused {
        app.ime.cursor = caret;
    }
    app.agents.query = query_field;
    y += q_rect.h + 8.0;

    // 4. 可滚动列表区域。
    let list_area = Rect::new(
        sidebar.x,
        y,
        sidebar.w,
        (sidebar.bottom() - y).max(0.0),
    );
    app.agents.sidebar_area = list_area;
    let query_lower = app.agents.query.text().trim().to_lowercase();
    let groups = build_groups(app);
    let show_headers = app.agents.scope == AgentScope::All;
    let active_addr = app
        .active_agent_address()
        .or_else(|| app.agents.current_address.clone());
    let now = now_ms();
    let scale = app.metrics.scale;
    let spin_turn = if cfg!(test) || !app.animations_on() {
        0.0
    } else {
        crate::icons::spin_turn()
    };
    let hover = app.pointer.hover;

    let hub = app.agents_hub();
    let hub = hub.borrow();
    let reg = hub.registry();

    // 第一遍：预计算各分组布局高度，先 clamp 滚动偏移再用合法 scroll 绘制，避免筛选/折叠后出现一帧越界空白。
    enum PreparedGroup {
        Search {
            group_idx: usize,
            matched: Vec<Terminal>,
        },
        Normal {
            group_idx: usize,
            forest: winc_agent::Forest,
            live_roots: Vec<usize>,
            exited_roots: Vec<usize>,
            show_header: bool,
            is_open: bool,
        },
    }

    let mut prepared = Vec::new();
    let mut total_h = 0.0_f32;
    let mut rendered_any = false;

    for (group_idx, group) in groups.iter().enumerate() {
        if !query_lower.is_empty() {
            let mut matched: Vec<Terminal> = group
                .members
                .iter()
                .filter(|t| {
                    let job = winc_agent::describe::job(t).unwrap_or_default();
                    let name = winc_agent::describe::name(t);
                    let st = state_word(t.state());
                    let hay = format!("{job} {name} {} {st}", t.address).to_lowercase();
                    hay.contains(&query_lower)
                })
                .cloned()
                .collect();
            if matched.is_empty() {
                continue;
            }
            matched.sort_by_key(|t| {
                let ts = t.status_ms.unwrap_or(t.created_ms);
                std::cmp::Reverse((ts, t.created_ms))
            });
            rendered_any = true;
            if show_headers {
                total_h += SIDEBAR_GROUP_H;
            }
            total_h += matched.len() as f32 * (SIDEBAR_ROW_H + 1.0);
            prepared.push(PreparedGroup::Search { group_idx, matched });
            continue;
        }

        let seen = winc_agent::SeenMap::new();
        let opts = TreeOptions {
            show_seen: true,
            open_address: active_addr.as_deref(),
            seen: &seen,
        };
        let forest = if group.include_live_shells {
            let mut sorted = group.members.clone();
            sorted.sort_by_key(|t| {
                let ts = t.status_ms.unwrap_or(t.created_ms);
                std::cmp::Reverse((t.live, ts, t.created_ms))
            });
            let mut f = winc_agent::Forest::default();
            for t in &sorted {
                let idx = f.nodes.len();
                f.nodes.push(winc_agent::Node {
                    address: t.address.clone(),
                    depth: 0,
                    children: Vec::new(),
                    ghost: !t.live,
                    missing_parent: false,
                });
                f.roots.push(idx);
            }
            f
        } else {
            winc_agent::tree::build_subset(group.members.iter(), reg, &opts)
        };

        let show_header = show_headers && (!forest.roots.is_empty() || group.remote_dot.is_some());
        if show_headers && !show_header {
            continue;
        }
        if show_header {
            total_h += SIDEBAR_GROUP_H;
        }

        let mut live_roots = Vec::new();
        let mut exited_roots = Vec::new();
        for &ridx in &forest.roots {
            let addr = &forest.nodes[ridx].address;
            let state = reg.get(addr).map_or(State::Exited, Terminal::state);
            let keep_live = state != State::Exited || !forest.nodes[ridx].children.is_empty();
            if keep_live {
                live_roots.push(ridx);
            } else {
                exited_roots.push(ridx);
            }
        }
        if !live_roots.is_empty() || !exited_roots.is_empty() {
            rendered_any = true;
        }
        total_h += live_roots.len() as f32 * (SIDEBAR_ROW_H + 1.0);
        let is_open = app.agents.exited_open.contains(&group.key);
        if !exited_roots.is_empty() {
            total_h += SIDEBAR_FOLD_H + 5.0;
            if is_open {
                total_h += exited_roots.len() as f32 * (SIDEBAR_ROW_H + 1.0);
            }
        }
        prepared.push(PreparedGroup::Normal {
            group_idx,
            forest,
            live_roots,
            exited_roots,
            show_header,
            is_open,
        });
    }

    app.agents.sidebar_content_h = total_h + 10.0;
    let max_scroll = (app.agents.sidebar_content_h - list_area.h).max(0.0);
    app.agents.sidebar_scroll = app.agents.sidebar_scroll.clamp(0.0, max_scroll);
    let scroll = app.agents.sidebar_scroll.round();
    let mut cur_y = 0.0_f32;

    // 第二遍：使用已 clamp 的 scroll 绘制各分组。
    for entry in &prepared {
        match entry {
            PreparedGroup::Search { group_idx, matched } => {
                let group = &groups[*group_idx];
                if show_headers {
                    draw_group_header(app, frame, colors, list_area, cur_y - scroll, group);
                    cur_y += SIDEBAR_GROUP_H;
                }
                for term in matched {
                    let row = Rect::new(
                        list_area.x + 6.0,
                        list_area.y + cur_y - scroll,
                        (list_area.w - 12.0).max(0.0),
                        SIDEBAR_ROW_H,
                    );
                    let parent_name = term
                        .parent
                        .as_deref()
                        .and_then(|pa| reg.get(pa))
                        .map(winc_agent::describe::name);
                    let subtitle = if let Some(pn) = parent_name {
                        t!("agents-dispatched-by", parent = pn)
                    } else if winc_agent::describe::job(term).is_some() {
                        winc_agent::describe::name(term)
                    } else {
                        state_word(term.state()).to_owned()
                    };
                    let target = AgentTarget::OpenAgent {
                        root: group.owner_root.clone(),
                        address: term.address.clone(),
                    };
                    let selected = active_addr.as_deref() == Some(term.address.as_str());
                    let hovered = hover == Hover::Agent(target.key());
                    if row.intersect(list_area).h > 0.0 {
                        draw_agent_row(
                            app,
                            frame,
                            colors,
                            row,
                            term,
                            &subtitle,
                            None,
                            now,
                            selected,
                            hovered,
                            spin_turn,
                            scale,
                            list_area,
                        );
                        app.hits.agents.push((row.intersect(list_area), target));
                    }
                    cur_y += SIDEBAR_ROW_H + 1.0;
                }
            }
            PreparedGroup::Normal {
                group_idx,
                forest,
                live_roots,
                exited_roots,
                show_header,
                is_open,
            } => {
                let group = &groups[*group_idx];
                if *show_header {
                    draw_group_header(app, frame, colors, list_area, cur_y - scroll, group);
                    cur_y += SIDEBAR_GROUP_H;
                }

                for &ridx in live_roots {
                    let addr = &forest.nodes[ridx].address;
                    let Some(term) = reg.get(addr) else {
                        continue;
                    };
                    let row = Rect::new(
                        list_area.x + 6.0,
                        list_area.y + cur_y - scroll,
                        (list_area.w - 12.0).max(0.0),
                        SIDEBAR_ROW_H,
                    );
                    let (child_count, need_count) = count_subtree(forest, ridx, reg);
                    let base_sub = if child_count > 0 {
                        t!("agents-children-count", count = child_count)
                    } else if winc_agent::describe::job(term).is_some() {
                        winc_agent::describe::name(term)
                    } else {
                        state_word(term.state()).to_owned()
                    };
                    let need_suffix = (need_count > 0)
                        .then(|| t!("agents-children-need", count = need_count));
                    let selected = active_addr
                        .as_deref()
                        .is_some_and(|a| subtree_contains(forest, ridx, a));
                    let target = AgentTarget::OpenAgent {
                        root: group.owner_root.clone(),
                        address: term.address.clone(),
                    };
                    let hovered = hover == Hover::Agent(target.key());
                    if row.intersect(list_area).h > 0.0 {
                        draw_agent_row(
                            app,
                            frame,
                            colors,
                            row,
                            term,
                            &base_sub,
                            need_suffix.as_deref(),
                            now,
                            selected,
                            hovered,
                            spin_turn,
                            scale,
                            list_area,
                        );
                        app.hits.agents.push((row.intersect(list_area), target));
                    }
                    cur_y += SIDEBAR_ROW_H + 1.0;
                }

                if !exited_roots.is_empty() {
                    let total_exited: usize = exited_roots
                        .iter()
                        .map(|&ridx| subtree_size(forest, ridx))
                        .sum();
                    let fold_rect = Rect::new(
                        list_area.x + 9.0,
                        list_area.y + cur_y - scroll + 3.0,
                        (list_area.w - 18.0).max(0.0),
                        SIDEBAR_FOLD_H,
                    );
                    let fold_target = AgentTarget::ToggleExited(group.key.clone());
                    let fold_hover = hover == Hover::Agent(fold_target.key());
                    if fold_rect.intersect(list_area).h > 0.0 {
                        let fclip = fold_rect.intersect(list_area);
                        let label = t!("agents-exited-fold", count = total_exited);
                        let pill_w = (frame.measure(small_font, &label) + 26.0).min(fold_rect.w);
                        let pill = Rect::new(fold_rect.x, fold_rect.y, pill_w, fold_rect.h);
                        if fold_hover {
                            frame.rect_clipped(pill, 5.0, colors.hover, fclip);
                        }
                        let dir = if *is_open {
                            crate::icons::Direction::Down
                        } else {
                            crate::icons::Direction::Right
                        };
                        crate::icons::chevron(
                            frame,
                            (pill.x + 9.0, pill.y + pill.h / 2.0),
                            5.5,
                            dir,
                            if fold_hover { colors.text } else { colors.soft },
                            fclip,
                        );
                        frame.text(
                            small_font,
                            (pill.x + 19.0, pill.y + (pill.h + s_ascent * 0.72) / 2.0),
                            &label,
                            if fold_hover { colors.text } else { colors.soft },
                            fclip,
                        );
                        app.hits.agents.push((pill.intersect(list_area), fold_target));
                    }
                    cur_y += SIDEBAR_FOLD_H + 5.0;

                    if *is_open {
                        for &ridx in exited_roots {
                            let addr = &forest.nodes[ridx].address;
                            let Some(term) = reg.get(addr) else {
                                continue;
                            };
                            let row = Rect::new(
                                list_area.x + 6.0,
                                list_area.y + cur_y - scroll,
                                (list_area.w - 12.0).max(0.0),
                                SIDEBAR_ROW_H,
                            );
                            let base_sub = if winc_agent::describe::job(term).is_some() {
                                winc_agent::describe::name(term)
                            } else {
                                state_word(term.state()).to_owned()
                            };
                            let selected = active_addr.as_deref() == Some(term.address.as_str());
                            let target = AgentTarget::OpenAgent {
                                root: group.owner_root.clone(),
                                address: term.address.clone(),
                            };
                            let hovered = hover == Hover::Agent(target.key());
                            if row.intersect(list_area).h > 0.0 {
                                draw_agent_row(
                                    app,
                                    frame,
                                    colors,
                                    row,
                                    term,
                                    &base_sub,
                                    None,
                                    now,
                                    selected,
                                    hovered,
                                    spin_turn,
                                    scale,
                                    list_area,
                                );
                                app.hits.agents.push((row.intersect(list_area), target));
                            }
                            cur_y += SIDEBAR_ROW_H + 1.0;
                        }
                    }
                }
            }
        }
    }

    drop(hub);

    if !rendered_any {
        let msg = if !query_lower.is_empty() {
            t!("agents-filter-empty")
        } else {
            t!("agents-lane-empty")
        };
        let mw = frame.measure(ui_font, msg);
        let my = list_area.y + 42.0;
        frame.text(
            ui_font,
            (list_area.x + (list_area.w - mw) / 2.0, my),
            msg,
            colors.muted,
            list_area,
        );
        if query_lower.is_empty() {
            let label = t!("agents-launch");
            let bw = frame.measure(small_font, label) + 24.0;
            let btn = Rect::new((list_area.x + (list_area.w - bw) / 2.0).round(), my + 24.0, bw, 28.0);
            let target = AgentTarget::LaunchMenu;
            let hovered = hover == Hover::Agent(target.key());
            frame.rect_clipped(btn, 7.0, if hovered { colors.hover } else { colors.card }, list_area);
            draw_rounded_border(frame, btn, 7.0, colors.edge, list_area);
            frame.text(
                small_font,
                (btn.x + 12.0, btn.y + (btn.h + s_ascent * 0.72) / 2.0),
                label,
                colors.text,
                list_area,
            );
            app.hits.agents.push((btn.intersect(list_area), target));
        }
    }

    if let Some(thumb) = scrollbar_thumb(list_area, app.agents.sidebar_scroll, app.agents.sidebar_content_h) {
        let look = app.scrollbar_look(
            ScrollArea::AgentsSidebar,
            0,
            app.agents.sidebar_scroll,
            Some(list_area),
        );
        crate::view::draw_thumb(frame, &p, thumb, look);
    }
}

fn draw_group_header(
    app: &App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    list_area: Rect,
    top_y: f32,
    group: &SidebarGroup,
) {
    let rect = Rect::new(list_area.x + 12.0, list_area.y + top_y, (list_area.w - 24.0).max(0.0), SIDEBAR_GROUP_H);
    if rect.intersect(list_area).h <= 0.0 {
        return;
    }
    let clip = list_area;
    let small_font = Font::ui(app.fonts.ui_small);
    let baseline = rect.y + (rect.h + small_ascent(app) * 0.72) / 2.0 + 2.0;
    let mut x = rect.x;
    if let Some(dot_color) = group.remote_dot {
        frame.rect_clipped(
            Rect::new(x, rect.y + rect.h / 2.0 - 1.0, 6.0, 6.0),
            3.0,
            dot_color,
            clip,
        );
        x += 12.0;
    }
    let mut right = rect.right();
    if let Some(badge) = &group.diff_badge {
        let bw = measure_diff_nums(app, frame, badge);
        if x + 40.0 < right - bw {
            draw_diff_nums(app, frame, colors, right - bw, baseline, badge, clip);
            right -= bw + 8.0;
        }
    }
    let title = truncate_text(frame, small_font, &group.title, (right - x).max(0.0));
    frame.text(small_font, (x, baseline), &title, colors.muted, clip);
}

#[allow(clippy::too_many_arguments)]
fn draw_agent_row(
    app: &App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    row: Rect,
    term: &Terminal,
    base_sub: &str,
    need_suffix: Option<&str>,
    now: u64,
    selected: bool,
    hovered: bool,
    spin_turn: f32,
    scale: f32,
    clip: Rect,
) {
    let state = term.state();
    let is_exit = state == State::Exited;
    if selected {
        frame.rect_clipped(row, 7.0, colors.selected, clip);
    } else if hovered {
        frame.rect_clipped(row, 7.0, colors.hover, clip);
    }

    let icon_rect = Rect::new(row.x + 8.0, (row.y + (row.h - 18.0) / 2.0).round(), 18.0, 18.0);
    frame.with_opacity(if is_exit { 0.55 } else { 1.0 }, |frame| {
        draw_icon(
            frame,
            winc_agent::describe::icon_kind(term),
            icon_rect,
            scale,
            colors.muted,
            clip,
        );
    });

    let text_x = icon_rect.right() + 9.0;
    let right = row.right() - 8.0;
    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    let row1_y = row.y + 6.0 + app.metrics.ui.ascent * 0.90;
    let row2_y = row.y + 24.0 + small_ascent(app) * 0.95;

    // 第一行右：状态图标（13px）。
    let mark_cx = right - 7.0;
    let mark_cy = row.y + 13.0;
    let mark_colors = if selected {
        colors.on_selected()
    } else {
        colors
    };
    draw_status_mark(
        frame,
        state,
        (mark_cx, mark_cy),
        13.0,
        spin_turn,
        mark_colors,
        clip,
    );

    // 第一行左：任务标题或名称。
    let title = winc_agent::describe::job(term).unwrap_or_else(|| winc_agent::describe::name(term));
    let title_color = if is_exit { colors.muted } else { colors.text };
    let shown_title = truncate_text(frame, ui_font, &title, (mark_cx - 12.0 - text_x).max(0.0));
    frame.text(ui_font, (text_x, row1_y), &shown_title, title_color, clip);

    // 第二行右：耗时。
    let elapsed = format_elapsed(winc_agent::describe::elapsed_ms(term, now));
    let ew = frame.measure(small_font, &elapsed);
    let sub_color = if selected { colors.muted } else { colors.soft };
    frame.text(small_font, (right - ew, row2_y), &elapsed, sub_color, clip);

    // 第二行左：子 agent 计数（可附琥珀「N 待处理」）/ 名称 / 状态词。
    let max_sub_w = (right - ew - 8.0 - text_x).max(0.0);
    let sub_clip = clip.intersect(Rect::new(text_x, row.y, max_sub_w, row.h));
    if let Some(need) = need_suffix {
        let sep = " · ";
        let sep_w = frame.measure(small_font, sep);
        let need_w = frame.measure(small_font, need);
        if max_sub_w <= need_w {
            let shown_need = truncate_text(frame, small_font, need, max_sub_w);
            frame.text(small_font, (text_x, row2_y), &shown_need, colors.warn, sub_clip);
        } else {
            let head = truncate_text(
                frame,
                small_font,
                base_sub,
                (max_sub_w - sep_w - need_w).max(0.0),
            );
            let mut sx = text_x;
            if !head.is_empty() {
                frame.text(small_font, (sx, row2_y), &head, sub_color, sub_clip);
                sx += frame.measure(small_font, &head);
                frame.text(small_font, (sx, row2_y), sep, sub_color, sub_clip);
                sx += sep_w;
            }
            frame.text(small_font, (sx, row2_y), need, colors.warn, sub_clip);
        }
    } else {
        let shown_sub = truncate_text(frame, small_font, base_sub, max_sub_w);
        frame.text(small_font, (text_x, row2_y), &shown_sub, sub_color, sub_clip);
    }
}

fn scope_title(app: &App) -> String {
    match &app.agents.scope {
        AgentScope::All => t!("agents-all-workspaces").to_owned(),
        AgentScope::RemoteWorkspace(ws) => ws.folder_name().to_owned(),
        AgentScope::Machine(name) => name.clone(),
        AgentScope::CurrentWorkspace => app
            .editor
            .root()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| t!("agents-all-workspaces").to_owned()),
    }
}

fn machine_dot_color(app: &App, machine: &str) -> Color {
    let colors = AgentColors::of(&app.palette);
    let machines = app.hc_all_machines();
    let state = machines
        .iter()
        .find(|(n, _)| n == machine)
        .and_then(|(_, m)| m.as_ref().map(|meta| &meta.state));
    match state {
        Some(winc_agent::MachineState::Connected) => colors.ok,
        Some(winc_agent::MachineState::Connecting) => colors.run,
        Some(winc_agent::MachineState::NeedsLogin) => colors.warn,
        Some(winc_agent::MachineState::Unreachable) => colors.err,
        _ => colors.soft,
    }
}

fn build_groups(app: &App) -> Vec<SidebarGroup> {
    let ws_pairs = app.agents_rail_workspaces_canon();
    let hc_workspaces = app.state.agents.hc_workspaces.clone();
    let machines = app.hc_all_machines();
    let all_terms: Vec<Terminal> = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        hub.registry().iter().cloned().collect()
    };

    match &app.agents.scope {
        AgentScope::CurrentWorkspace => {
            let cur_root = app.editor.root().map(std::path::Path::to_path_buf);
            let cur_canon = cur_root
                .as_deref()
                .map(crate::app::agents::ownership::canonical);
            let mut members = Vec::new();
            for term in all_terms {
                let is_cand = {
                    let hub = app.agents_hub();
                    let hub = hub.borrow();
                    winc_agent::tree::is_candidate(&term, hub.registry().terminals())
                };
                if !is_cand {
                    continue;
                }
                if let Some(ref cur) = cur_canon {
                    if app
                        .agent_owner_in(&term, &ws_pairs)
                        .is_some_and(|owner| crate::app::agents::ownership::canonical(&owner) == *cur)
                    {
                        members.push(term);
                    }
                } else {
                    members.push(term);
                }
            }
            vec![SidebarGroup {
                key: cur_root
                    .as_ref()
                    .map_or_else(|| "current".into(), |p| p.to_string_lossy().into_owned()),
                title: scope_title(app),
                owner_root: cur_root,
                remote_dot: None,
                diff_badge: None,
                members,
                include_live_shells: false,
            }]
        }
        AgentScope::RemoteWorkspace(hc_ws) => {
            let members: Vec<Terminal> = {
                let hub = app.agents_hub();
                let hub = hub.borrow();
                let reg = hub.registry();
                all_terms
                    .into_iter()
                    .filter(|t| {
                        let (root_addr, _, cwd) =
                            crate::app::agents::ownership::root_info(t, reg);
                        if let Some(owner) =
                            crate::app::agents::ownership::resolve_hc_workspace_owner(
                                &root_addr,
                                &cwd,
                                &hc_workspaces,
                            )
                        {
                            return owner == *hc_ws;
                        }
                        winc_agent::machine_of(&root_addr) == Some(hc_ws.machine.as_str())
                            && crate::app::agents::ownership::posix_path_inside(
                                &cwd.to_string_lossy(),
                                &hc_ws.path,
                            )
                    })
                    .filter(|t| t.live || winc_agent::tree::is_candidate(t, reg.terminals()))
                    .collect()
            };
            vec![SidebarGroup {
                key: format!("hc:{}{}", hc_ws.machine, hc_ws.path),
                title: hc_ws.folder_name().to_owned(),
                owner_root: None,
                remote_dot: Some(machine_dot_color(app, &hc_ws.machine)),
                diff_badge: None,
                members,
                include_live_shells: true,
            }]
        }
        AgentScope::Machine(machine) => {
            let members: Vec<Terminal> = {
                let hub = app.agents_hub();
                let hub = hub.borrow();
                let reg = hub.registry();
                all_terms
                    .into_iter()
                    .filter(|t| {
                        t.machine() == Some(machine.as_str())
                            && (t.live || winc_agent::tree::is_candidate(t, reg.terminals()))
                    })
                    .collect()
            };
            vec![SidebarGroup {
                key: format!("m:{machine}"),
                title: machine.clone(),
                owner_root: None,
                remote_dot: Some(machine_dot_color(app, machine)),
                diff_badge: None,
                members,
                include_live_shells: true,
            }]
        }
        AgentScope::All => {
            let mut local_groups: Vec<SidebarGroup> = ws_pairs
                .iter()
                .map(|(ws, _)| {
                    let title = ws
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| ws.to_string_lossy().into_owned());
                    let badge = app.workspace_changes_badge(ws);
                    SidebarGroup {
                        key: ws.to_string_lossy().into_owned(),
                        title,
                        owner_root: Some(ws.clone()),
                        remote_dot: None,
                        diff_badge: badge,
                        members: Vec::new(),
                        include_live_shells: false,
                    }
                })
                .collect();
            let mut other_local = Vec::new();
            let mut hc_ws_groups: Vec<SidebarGroup> = hc_workspaces
                .iter()
                .map(|ws| SidebarGroup {
                    key: format!("hc:{}{}", ws.machine, ws.path),
                    title: format!("{} · {}", ws.folder_name(), ws.machine),
                    owner_root: None,
                    remote_dot: Some(machine_dot_color(app, &ws.machine)),
                    diff_badge: None,
                    members: Vec::new(),
                    include_live_shells: true,
                })
                .collect();
            let mut machine_groups: Vec<SidebarGroup> = machines
                .iter()
                .map(|(name, _)| SidebarGroup {
                    key: format!("m:{name}"),
                    title: name.clone(),
                    owner_root: None,
                    remote_dot: Some(machine_dot_color(app, name)),
                    diff_badge: None,
                    members: Vec::new(),
                    include_live_shells: true,
                })
                .collect();

            for term in all_terms {
                let (is_cand, hc_owner) = {
                    let hub = app.agents_hub();
                    let hub = hub.borrow();
                    let reg = hub.registry();
                    let cand = winc_agent::tree::is_candidate(&term, reg.terminals());
                    let owner = if term.machine().is_some() {
                        let (root_addr, _, cwd) =
                            crate::app::agents::ownership::root_info(&term, reg);
                        crate::app::agents::ownership::resolve_hc_workspace_owner(
                            &root_addr,
                            &cwd,
                            &hc_workspaces,
                        )
                    } else {
                        None
                    };
                    (cand, owner)
                };
                if let Some(m) = term.machine() {
                    if !(term.live || is_cand) {
                        continue;
                    }
                    if let Some(owner_ws) = hc_owner
                        && let Some(idx) = hc_workspaces.iter().position(|w| *w == owner_ws)
                    {
                        hc_ws_groups[idx].members.push(term);
                    } else if let Some(g) = machine_groups.iter_mut().find(|g| g.title == m) {
                        g.members.push(term);
                    }
                    continue;
                }
                if !is_cand {
                    continue;
                }
                if let Some(owner) = app.agent_owner_in(&term, &ws_pairs) {
                    let c = crate::app::agents::ownership::canonical(&owner);
                    if let Some(idx) = ws_pairs.iter().position(|(_, w)| *w == c) {
                        local_groups[idx].members.push(term);
                    } else {
                        other_local.push(term);
                    }
                } else {
                    other_local.push(term);
                }
            }
            if !other_local.is_empty() {
                local_groups.push(SidebarGroup {
                    key: "other".into(),
                    title: t!("agents-other-dirs").to_owned(),
                    owner_root: None,
                    remote_dot: None,
                    diff_badge: None,
                    members: other_local,
                    include_live_shells: false,
                });
            }
            local_groups.extend(hc_ws_groups);
            local_groups.extend(machine_groups.into_iter().filter(|g| {
                !g.members.is_empty() || !hc_workspaces.iter().any(|ws| ws.machine == g.title)
            }));
            local_groups
        }
    }
}
