//! 侧栏列表绘制：Agent 列表（派发树嵌在任务下面），以及只有改动的文件列表。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::rc::Rc;

use cpui_render::{Color, Font, Frame, Rect, StrokeStyle};
use winc_agent::{ConnectionState, RootOrder, State, Terminal, TreeOptions};
use winc_i18n::t;
use winc_layout::agents::list::{
    FoldState, GROUP_H, INDENT, ROOT_H, ROW_GAP, Row, RowKind, Weight, expanded_groups, flatten,
    rows_height,
};
use winc_layout::agents::shell::SIDE_PAD;
use winc_layout::scrollbar_thumb;

use super::shell::WorkbenchChrome;
use super::{
    AgentColors, draw_diff_nums, draw_icon, draw_rounded_border, format_elapsed, measure_diff_nums,
    now_ms, small_ascent, state_word, truncate_text,
};
use crate::app::agents::{AgentScope, AgentTarget};
use crate::app::{App, Hover, ScrollArea};

/// 一个侧栏分组的数据。
#[derive(Clone)]
pub(crate) struct SidebarGroup {
    section: Section,
    key: String,
    title: String,
    owner_root: Option<PathBuf>,
    remote_dot: Option<Color>,
    diff_badge: Option<crate::app::agents::changes::ChangesBadge>,
    members: Vec<Terminal>,
    /// 远程主机范围下允许直接展示存活的普通 shell（与 `machines.rs` 一致）。
    include_live_shells: bool,
}

/// 同一工作区内的顺序。唤醒后恢复原来的置顶和分组。
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Section {
    Pinned,
    Named(String),
    Regular,
    Later,
}

impl App {
    fn sidebar_groups(&self) -> Rc<Vec<SidebarGroup>> {
        let key = self.agent_lists_key();
        self.agents.groups_cache.get_or(key, || {
            let mut groups = build_groups(self);
            // 未读入口按区块、创建时间倒序定位，和主任务的默认顺序一致。
            for group in &mut groups {
                group
                    .members
                    .sort_by_key(|term| std::cmp::Reverse(term.created_ms));
            }
            if self.state.agents.session_list.is_empty() {
                return groups;
            }
            let now = now_ms();
            groups
                .into_iter()
                .flat_map(|g| organize(self, g, now))
                .collect()
        })
    }

    /// 取当前范围内尚未打开的完成轮次，包括折叠在派发树内的子任务。
    pub(crate) fn unread_target(&self) -> Option<(usize, AgentTarget)> {
        let groups = self.sidebar_groups();
        let current = self
            .visible_agent_address()
            .or_else(|| self.agents.current_address.clone());
        let mut count = 0;
        let mut first = None;
        let mut after = None;
        let mut passed_current = false;
        let mut fallback = None;
        for group in groups.iter().filter(|g| g.section != Section::Later) {
            for term in &group.members {
                let is_current = current.as_deref() == Some(term.address.as_str());
                passed_current |= is_current;
                if term.state() != State::Done || self.agent_facts(term).weight != Weight::Fresh {
                    continue;
                }
                count += 1;
                if is_current {
                    fallback = Some(term);
                } else if passed_current {
                    after.get_or_insert(term);
                } else {
                    first.get_or_insert(term);
                }
            }
        }
        let term = after.or(first).or(fallback)?;
        Some((
            count,
            AgentTarget::OpenUnread(term.address.clone(), term.created_ms),
        ))
    }
}

fn organize(app: &App, mut group: SidebarGroup, now: u64) -> Vec<SidebarGroup> {
    let prefs = &app.state.agents;
    let mut bins: BTreeMap<Section, Vec<Terminal>> = BTreeMap::new();
    for term in std::mem::take(&mut group.members) {
        let section = match prefs.session_entry(&term.address, term.created_ms) {
            Some(e) if e.wake_ms > now => Section::Later,
            Some(e) if e.pinned => Section::Pinned,
            Some(e) if !e.group.is_empty() => Section::Named(e.group.clone()),
            _ => Section::Regular,
        };
        bins.entry(section).or_default().push(term);
    }
    // 空远端主机仍保留启动入口。
    if bins.is_empty() {
        return vec![group];
    }
    let divided = bins.len() > 1;
    bins.into_iter()
        .enumerate()
        .map(|(index, (section, members))| {
            let label = match &section {
                Section::Pinned => t!("agents-list-pinned"),
                Section::Named(name) => name,
                Section::Regular if divided => t!("agents-list-other"),
                Section::Regular => "",
                Section::Later => t!("agents-list-later"),
            };
            let title = if label.is_empty() {
                group.title.clone()
            } else if app.agents.scope == AgentScope::All {
                format!("{} · {label}", group.title)
            } else {
                label.to_owned()
            };
            let key = if section == Section::Regular {
                group.key.clone()
            } else {
                format!("{}:{section:?}", group.key)
            };
            SidebarGroup {
                key,
                title,
                section,
                members,
                diff_badge: if index == 0 {
                    group.diff_badge.take()
                } else {
                    None
                },
                ..group.clone()
            }
        })
        .collect()
}

/// 历史入口始终可用；未读数只统计本范围。分组输入复用侧栏文本框和输入法。
fn draw_list_actions(app: &mut App, frame: &mut Frame<'_>, rect: Rect, clip: Rect) {
    let chrome = WorkbenchChrome::of(&app.palette);
    if app.agents.group_edit.is_some() && app.focus != crate::app::Focus::AgentQuery {
        app.finish_agent_group(false);
    }
    if app.agents.group_edit.is_some() {
        frame.rect_clipped(rect, 7.0, chrome.sel, clip);
        draw_rounded_border(frame, rect, 7.0, app.palette.accent, clip);
        app.agents.query_rect = rect;
        let mut field = std::mem::take(&mut app.agents.query);
        app.ime.cursor = crate::view::draw_bar_field(
            app,
            frame,
            rect.inset(7.0, 0.0),
            &mut field,
            t!("agents-list-group-prompt"),
            true,
        );
        app.agents.query = field;
        return;
    }
    app.agents.query_rect = Rect::default();
    let mut history = rect;
    if let Some((count, target)) = app.unread_target() {
        let label = t!("agents-list-unread", count = count);
        let w = (frame.measure(Font::ui(app.fonts.ui_small), &label) + 16.0)
            .min((rect.w - 34.0).max(0.0));
        if w > 20.0 {
            let button = Rect::new(rect.right() - w, rect.y + 3.0, w, rect.h - 6.0);
            let hovered = app.pointer.hover == Hover::Agent(target.key());
            let accent = app.palette.accent;
            frame.rect_clipped(
                button,
                7.0,
                accent.alpha(if hovered { 0.18 } else { 0.09 }),
                clip,
            );
            crate::view::ui_text_small(
                frame,
                app,
                button.x + 8.0,
                button,
                &label,
                accent,
                button.intersect(clip),
            );
            app.hits.agents.push((button.intersect(clip), target));
            history.w -= w + 4.0;
        }
    }
    let target = AgentTarget::OpenHistory;
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    if hovered {
        frame.rect_clipped(history, 8.0, chrome.hover, clip);
    }
    let fg = if hovered { chrome.ink } else { chrome.mute };
    crate::icons::history(
        frame,
        (history.x + 15.0, history.y + history.h * 0.5),
        fg,
        clip,
    );
    let label = truncate_text(
        frame,
        Font::ui(app.fonts.ui),
        t!("agents-list-history"),
        (history.w - 34.0).max(0.0),
    );
    crate::view::ui_text(
        frame,
        app,
        history.x + 29.0,
        history,
        &label,
        fg,
        history.intersect(clip),
    );
    app.hits.agents.push((history.intersect(clip), target));
}

/// 绘制整个侧栏 Agent 视图（模式栏以下）。
pub(in crate::view) fn draw_agents_sidebar(app: &mut App, frame: &mut Frame<'_>) {
    let sidebar = app.layout.sidebar;
    let clip = sidebar;
    let p = app.palette.clone();
    let chrome = WorkbenchChrome::of(&p);
    let colors = AgentColors::of(&p);
    let mut y = app.layout.sidebar_top();

    let ui_font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    let s_ascent = small_ascent(app);

    let conn_state = app.agents_hub().borrow().state().clone();
    // 断线提示条。
    if matches!(conn_state, ConnectionState::Lost { .. }) {
        let banner = Rect::new(
            sidebar.x + SIDE_PAD,
            y,
            (sidebar.w - 2.0 * SIDE_PAD).max(0.0),
            26.0,
        );
        frame.rect_clipped(banner, 7.0, chrome.need_bg, clip);
        draw_rounded_border(frame, banner, 7.0, chrome.need_dot.alpha(0.35), clip);
        let msg = truncate_text(
            frame,
            small_font,
            t!("agents-disconnected"),
            (banner.w - 16.0).max(0.0),
        );
        frame.text(
            small_font,
            (
                banner.x + 8.0,
                banner.y + (banner.h + s_ascent * 0.72) / 2.0,
            ),
            &msg,
            chrome.need,
            clip,
        );
        y += 32.0;
    }

    let actions = Rect::new(
        sidebar.x + SIDE_PAD,
        y + 2.0,
        (sidebar.w - 2.0 * SIDE_PAD).max(0.0),
        30.0,
    );
    if actions.w > 24.0 && actions.bottom() < sidebar.bottom() {
        draw_list_actions(app, frame, actions, clip);
        y = actions.bottom() + 2.0;
    }

    // 缺失 / 版本过旧空态。
    if matches!(
        conn_state,
        ConnectionState::Missing | ConnectionState::Incompatible { .. }
    ) {
        app.agents.sidebar_area =
            Rect::new(sidebar.x, y, sidebar.w, (sidebar.bottom() - y).max(0.0));
        app.agents.sidebar_content_h = 0.0;
        let (title, desc) = match conn_state {
            ConnectionState::Missing => (
                t!("agents-missing-title"),
                t!("agents-missing-desc").to_owned(),
            ),
            ConnectionState::Incompatible { version } => (
                t!("agents-incompatible-title"),
                t!("agents-incompatible-desc", version = version),
            ),
            _ => unreachable!(),
        };
        let cy = y + 64.0;
        let tw = frame.measure(ui_font, title);
        frame.text(
            ui_font,
            (sidebar.x + (sidebar.w - tw) / 2.0, cy),
            title,
            chrome.ink,
            clip,
        );
        let shown_desc = truncate_text(frame, small_font, &desc, (sidebar.w - 28.0).max(0.0));
        let dw = frame.measure(small_font, &shown_desc);
        frame.text(
            small_font,
            (sidebar.x + (sidebar.w - dw) / 2.0, cy + 24.0),
            &shown_desc,
            chrome.mute,
            clip,
        );
        let label = t!("agents-recheck");
        let bw = frame.measure(small_font, label) + 24.0;
        let btn = Rect::new(
            (sidebar.x + (sidebar.w - bw) / 2.0).round(),
            cy + 48.0,
            bw,
            28.0,
        );
        let target = AgentTarget::Recheck;
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        frame.rect_clipped(
            btn,
            8.0,
            if hovered { chrome.hover } else { chrome.sel },
            clip,
        );
        draw_rounded_border(frame, btn, 8.0, chrome.sel_border, clip);
        frame.text(
            small_font,
            (btn.x + 12.0, btn.y + (btn.h + s_ascent * 0.72) / 2.0),
            label,
            chrome.ink,
            clip,
        );
        app.hits.agents.push((btn.intersect(clip), target));
        return;
    }

    // 任务看板。
    let entry_rect = Rect::new(
        sidebar.x + SIDE_PAD,
        y + 2.0,
        (sidebar.w - 2.0 * SIDE_PAD).max(0.0),
        30.0,
    );
    if entry_rect.w > 24.0 && entry_rect.bottom() < sidebar.bottom() {
        let board_on = app.board_active();
        let target = AgentTarget::OpenBoards;
        let hovered = app.pointer.hover == Hover::Agent(target.key());
        if board_on || hovered {
            frame.rect_clipped(
                entry_rect,
                8.0,
                if board_on { chrome.sel } else { chrome.hover },
                clip,
            );
            if board_on {
                draw_rounded_border(frame, entry_rect, 8.0, chrome.sel_border, clip);
            }
        }
        let fg = if board_on || hovered {
            chrome.ink
        } else {
            chrome.mute
        };
        let icon_r = Rect::new(entry_rect.x + 8.0, entry_rect.y + 8.0, 14.0, 14.0);
        super::board::draw_kanban_icon(frame, icon_r, fg, clip);
        crate::view::ui_text(
            frame,
            app,
            entry_rect.x + 29.0,
            entry_rect,
            t!("agents-boards-title"),
            fg,
            clip,
        );
        let needs = {
            let hub = app.agents_hub();
            let hub = hub.borrow();
            let connected = *hub.state() == ConnectionState::Ready;
            hub.boards.total_needs_you(hub.registry(), connected)
        };
        if needs > 0 {
            let badge_txt = needs.to_string();
            let bw = (frame.measure(small_font, &badge_txt) + 10.0).max(18.0);
            let badge = Rect::new(
                entry_rect.right() - bw - 6.0,
                entry_rect.y + (entry_rect.h - 17.0) / 2.0,
                bw,
                17.0,
            );
            frame.rect_clipped(badge, 8.5, chrome.need_dot, clip);
            let tw = frame.measure(small_font, &badge_txt);
            frame.text(
                small_font,
                (
                    badge.x + (badge.w - tw) / 2.0,
                    badge.y + (badge.h + s_ascent * 0.72) / 2.0,
                ),
                &badge_txt,
                Color::hex(0xFFFFFF),
                clip,
            );
        }
        app.hits.agents.push((entry_rect.intersect(clip), target));
        y = entry_rect.bottom() + 4.0;
    }

    // 可滚动列表区域。
    let list_area = Rect::new(sidebar.x, y, sidebar.w, (sidebar.bottom() - y).max(0.0));
    app.agents.sidebar_area = list_area;
    let query_lower = app
        .agents
        .group_edit
        .as_ref()
        .map_or_else(
            || app.agents.query.text(),
            |(_, _, previous)| previous.as_str(),
        )
        .trim()
        .to_lowercase();
    let groups = app.sidebar_groups();
    let show_headers =
        app.agents.scope == AgentScope::All || groups.iter().any(|g| g.section != Section::Regular);
    let active_addr = app
        .active_agent_address()
        .or_else(|| app.agents.current_address.clone());
    // 只重画图标时用时文字不更新：它只有一部分在重画的范围里。
    let partial = app.frame.incremental.partial;
    if !partial {
        app.agents.painted_ms = now_ms();
    }
    let now = app.agents.painted_ms;
    let spin_turn = if cfg!(test) || !app.animations_on() {
        0.0
    } else {
        crate::icons::spin_turn()
    };
    app.release_held_rows();

    let hub = app.agents_hub();
    let hub = hub.borrow();
    let reg = hub.registry();

    // 先排出每一组的行，滚动位置限制在内容以内以后再画，筛选、折叠后不出现一帧空白。
    let mut lists: Vec<Listed> = Vec::new();
    let mut total_h = 0.0_f32;
    let mut rendered_any = false;
    for (at, group) in groups.iter().enumerate() {
        let searching = !query_lower.is_empty();
        let forest = if searching {
            let matched = group
                .members
                .iter()
                .filter(|t| matches_query(t, &query_lower));
            flat_forest(matched.cloned().collect())
        } else if group.include_live_shells {
            flat_forest(group.members.clone())
        } else {
            let seen = winc_agent::SeenMap::new();
            let opts = TreeOptions {
                show_seen: true,
                open_address: active_addr.as_deref(),
                seen: &seen,
                order: RootOrder::Created,
            };
            winc_agent::tree::build_subset(group.members.iter(), reg, &opts)
        };
        let show_header = show_headers
            && (!forest.roots.is_empty() || (!searching && group.remote_dot.is_some()));
        if forest.roots.is_empty() && !show_header {
            continue;
        }
        let state = FoldState {
            fold: &app.agents.fold,
            open: active_addr.as_deref(),
            // 搜索到的已退出 agent 直接列出。
            exited_open: searching || app.agents.exited_open.contains(&group.key),
            held: &app.agents.held,
        };
        let facts = |address: &str| {
            let mut facts =
                (reg.get(address)).map_or_else(Default::default, |term| app.agent_facts(term));
            // 用户主动整理过的退出会话仍须可见，绘制时仍显示真实状态。
            if group.section != Section::Regular && facts.weight == Weight::Exited {
                facts.weight = Weight::Quiet;
            }
            facts
        };
        let rows = flatten(&forest, facts, &state);
        rendered_any |= !rows.is_empty();
        let header_h = if show_header { GROUP_H } else { 0.0 };
        let y = total_h + header_h;
        total_h = y + rows_height(&rows);
        lists.push(Listed {
            at,
            forest,
            rows,
            show_header,
            y,
        });
    }

    // 仅有远端主机分组时仍在组头下方提供启动入口。
    let show_launch_row = !lists.is_empty() && query_lower.is_empty();
    let launch_y = total_h;
    if show_launch_row {
        total_h += ROOT_H;
    }
    app.agents.sidebar_content_h = total_h + 10.0;
    let max_scroll = (app.agents.sidebar_content_h - list_area.h).max(0.0);
    // 跳到某个 agent 后把它的行滚进可见范围，列表里还没有它时留到下一帧。
    if let Some(address) = app.agents.reveal.clone() {
        let found = lists.iter().find_map(|list| {
            let row = list.rows.iter().find(|row| {
                matches!(row.kind, RowKind::Agent { node, .. }
                    if list.forest.nodes[node].address == address)
            })?;
            Some((list.y + row.y, row.h))
        });
        if let Some((top, h)) = found {
            let scroll = &mut app.agents.sidebar_scroll;
            let margin = GROUP_H;
            if top - margin < *scroll {
                *scroll = top - margin;
            } else if top + h + margin > *scroll + list_area.h {
                *scroll = top + h + margin - list_area.h;
            }
            app.agents.reveal = None;
        }
    }
    app.agents.sidebar_scroll = app.agents.sidebar_scroll.clamp(0.0, max_scroll);
    let scroll = app.agents.sidebar_scroll.round();

    // 横滑、切换工作区时整个列表平移并淡出、淡入。
    let (dx, opacity) = app.list_shift();
    let moved = Rect::new(list_area.x + dx, list_area.y, list_area.w, list_area.h);
    let paint = RowPaint {
        chrome,
        accent: p.accent,
        now,
        spin_turn,
        clip: list_area,
        flat: !query_lower.is_empty(),
    };
    frame.with_opacity(opacity, |frame| {
        for list in &lists {
            let group = &groups[list.at];
            if list.show_header {
                let top = list.y - GROUP_H - scroll;
                draw_group_header(app, frame, chrome, colors, list_area, (dx, top), group);
            }
            let row_x = moved.x + SIDE_PAD;
            let row_w = (moved.w - 2.0 * SIDE_PAD).max(0.0);
            // 展开的子任务树先画一层柔和的圆角分组底色（`.tree.kids`）。
            for (g_top, g_bottom) in expanded_groups(&list.rows) {
                let g_rect = Rect::new(
                    row_x,
                    moved.y + list.y + g_top - scroll,
                    row_w,
                    (g_bottom - g_top).max(0.0),
                );
                if g_rect.intersect(list_area).h > 0.0 {
                    frame.rect_clipped(g_rect, 11.0, chrome.group, list_area);
                }
            }
            for row in &list.rows {
                let rect = Rect::new(row_x, moved.y + list.y + row.y - scroll, row_w, row.h);
                if rect.intersect(list_area).h <= 0.0 {
                    continue;
                }
                // 选中行的阴影超出行的范围，留出余量。
                if partial && !frame.damaged(rect.inset(-8.0, -8.0)) {
                    continue;
                }
                match &row.kind {
                    RowKind::ExitedFold { count, open } => {
                        draw_exited_fold(app, frame, &paint, rect, &group.key, (*count, *open));
                    }
                    RowKind::Agent { node, .. } => {
                        let node = &list.forest.nodes[*node];
                        let Some(term) = reg.get(&node.address) else {
                            // 上级已经删除：只留一行说明，子 agent 仍挂在下面。
                            crate::view::ui_text(
                                frame,
                                app,
                                rect.x + 34.0,
                                rect,
                                t!("agents-missing-parent"),
                                chrome.dim,
                                list_area,
                            );
                            continue;
                        };
                        let selected = active_addr.as_deref() == Some(term.address.as_str());
                        let parent = (term.parent.as_deref())
                            .and_then(|p| reg.get(p))
                            .map(winc_agent::describe::name);
                        draw_agent_row(
                            app,
                            frame,
                            &paint,
                            rect,
                            (term, parent),
                            row,
                            group.owner_root.as_ref(),
                            selected,
                        );
                    }
                }
            }
        }
        if show_launch_row {
            let row_x = moved.x + SIDE_PAD;
            let row_w = (moved.w - 2.0 * SIDE_PAD).max(0.0);
            let rect = Rect::new(row_x, moved.y + launch_y - scroll, row_w, ROOT_H);
            if rect.intersect(list_area).h > 0.0 && (!partial || frame.damaged(rect)) {
                draw_launch_row(app, frame, &paint, rect);
            }
        }
    });

    drop(hub);

    if lists.is_empty() && query_lower.is_empty() {
        frame.with_opacity(opacity, |frame| {
            super::empty::draw(app, frame, moved, list_area)
        });
    } else if !rendered_any && !query_lower.is_empty() {
        let msg = t!("agents-filter-empty");
        let mw = frame.measure(ui_font, msg);
        frame.text(
            ui_font,
            (list_area.x + (list_area.w - mw) / 2.0, list_area.y + 42.0),
            msg,
            chrome.mute,
            list_area,
        );
    }

    if let Some(thumb) = scrollbar_thumb(
        list_area,
        app.agents.sidebar_scroll,
        app.agents.sidebar_content_h,
    ) {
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
    chrome: WorkbenchChrome,
    colors: AgentColors,
    list_area: Rect,
    (dx, top_y): (f32, f32),
    group: &SidebarGroup,
) {
    let rect = Rect::new(
        list_area.x + dx + SIDE_PAD + 10.0,
        list_area.y + top_y,
        (list_area.w - 2.0 * (SIDE_PAD + 10.0)).max(0.0),
        GROUP_H,
    );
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
    frame.text(small_font, (x, baseline), &title, chrome.dim, clip);
}

/// 一组排好的行。
struct Listed {
    /// 在 `groups` 中的下标。
    at: usize,
    forest: winc_agent::Forest,
    rows: Vec<Row>,
    show_header: bool,
    /// 第一行的上沿，从列表内容的顶端算起。
    y: f32,
}

/// 绘制各行共用的参数。
struct RowPaint {
    chrome: WorkbenchChrome,
    accent: Color,
    now: u64,
    spin_turn: f32,
    clip: Rect,
    /// 搜索结果：不按派发关系缩进，写明由谁派发。
    flat: bool,
}

/// 任务名、名称、地址或状态是否包含 `query`（小写）。
fn matches_query(term: &Terminal, query: &str) -> bool {
    let job = winc_agent::describe::job(term).unwrap_or_default();
    let name = winc_agent::describe::name(term);
    let state = state_word(term.state());
    format!("{job} {name} {} {state}", term.address)
        .to_lowercase()
        .contains(query)
}

/// 不分上下级的列表：仍在运行的在前，新建的在前。
fn flat_forest(mut terms: Vec<Terminal>) -> winc_agent::Forest {
    terms.sort_by_key(|t| std::cmp::Reverse((t.live, t.created_ms)));
    let mut forest = winc_agent::Forest::default();
    for term in terms {
        forest.roots.push(forest.nodes.len());
        forest.nodes.push(winc_agent::Node {
            address: term.address,
            depth: 0,
            children: Vec::new(),
            ghost: !term.live,
            missing_parent: false,
        });
    }
    forest
}

/// 绘制「已退出 N」。
fn draw_exited_fold(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &RowPaint,
    rect: Rect,
    key: &str,
    (count, open): (usize, bool),
) {
    let (chrome, clip) = (paint.chrome, paint.clip);
    let target = AgentTarget::ToggleExited(key.to_owned());
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    if hovered {
        frame.rect_clipped(rect, 8.0, chrome.hover, clip);
    }
    let color = if hovered { chrome.mute } else { chrome.dim };
    let dir = if open {
        crate::icons::Direction::Down
    } else {
        crate::icons::Direction::Right
    };
    let at = (rect.x + 17.0, rect.y + rect.h / 2.0);
    crate::icons::chevron(frame, at, 5.5, dir, color, clip);
    let label = t!("agents-exited-fold", count = count);
    crate::view::ui_text_small(frame, app, rect.x + 34.0, rect, &label, color, clip);
    app.hits.agents.push((rect.intersect(clip), target));
}

/// 列表末尾的「+ 启动 agent」操作行：已有 agent 时也能直接启动新的 agent。
fn draw_launch_row(app: &mut App, frame: &mut Frame<'_>, paint: &RowPaint, rect: Rect) {
    let (chrome, clip) = (paint.chrome, paint.clip);
    let target = AgentTarget::LaunchMenu;
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    if hovered {
        frame.rect_clipped(rect, 9.0, chrome.hover, clip);
    }
    let color = if hovered { chrome.ink } else { chrome.dim };
    let icon_left = rect.x + 10.0;
    let icon_size = 16.0;
    crate::icons::plus(
        frame,
        (icon_left + icon_size / 2.0, rect.y + rect.h / 2.0),
        10.5,
        color,
        clip,
    );
    let x = icon_left + icon_size + 9.0;
    let label = truncate_text(
        frame,
        Font::ui(app.fonts.ui),
        t!("agents-launch"),
        (rect.right() - 10.0 - x).max(0.0),
    );
    crate::view::ui_text(frame, app, x, rect, &label, color, clip);
    app.hits.agents.push((rect.intersect(clip), target));
}

/// 主任务第二行的文字：等你处理时是卡在哪里，运行中是正在做什么（不含耗时，耗时在右侧）。
fn detail(term: &Terminal, weight: Weight) -> String {
    let message = (term.status.as_ref())
        .and_then(|s| s.msg.as_deref())
        .and_then(|m| m.lines().map(str::trim).find(|l| !l.is_empty()));
    let title = (term.status.as_ref())
        .and_then(|s| s.title.as_deref())
        .and_then(|m| m.lines().map(str::trim).find(|l| !l.is_empty()));
    match (weight, message, title) {
        (Weight::Need, Some(message), _) => message.to_owned(),
        (Weight::Running | Weight::Fresh, Some(message), _) => message.to_owned(),
        (Weight::Running | Weight::Fresh, None, Some(title)) => title.to_owned(),
        _ => state_word(term.state()).to_owned(),
    }
}

/// 绘制一个 agent：整行等宽，内容按缩进右移；有子 agent 时悬停图标变成折叠箭头。
#[allow(clippy::too_many_arguments)]
fn draw_agent_row(
    app: &mut App,
    frame: &mut Frame<'_>,
    paint: &RowPaint,
    rect: Rect,
    (term, parent): (&Terminal, Option<String>),
    row: &Row,
    owner: Option<&PathBuf>,
    selected: bool,
) {
    let RowKind::Agent {
        tall,
        descendants,
        needs,
        folded,
        ..
    } = row.kind
    else {
        return;
    };
    let (chrome, clip) = (paint.chrome, paint.clip);
    let open = AgentTarget::OpenAgent {
        root: owner.cloned(),
        address: term.address.clone(),
    };
    let fold = folded.map(|folded| AgentTarget::ToggleFold {
        address: term.address.clone(),
        created_ms: term.created_ms,
        fold: !folded,
    });
    let on_fold = (fold.as_ref()).is_some_and(|f| app.pointer.hover == Hover::Agent(f.key()));
    let hovered = on_fold || app.pointer.hover == Hover::Agent(open.key());
    if selected {
        // 选中的一行浮起（浅色白底带轻微阴影，深色亮透白底），加半像素描边。
        if let Some(shadow) = chrome.sel_shadow {
            let covered = frame.covered(rect, 9.0);
            frame.shadow(rect, 9.0, 5.0, 1.0, shadow, Some(covered));
        }
        frame.rect_clipped(rect, 9.0, chrome.sel, clip);
        frame.stroke_rounded(
            rect.inset(0.25, 0.25),
            8.75,
            StrokeStyle::new(0.5),
            chrome.sel_border,
            clip,
        );
    } else if hovered {
        frame.rect_clipped(rect, 9.0, chrome.hover, clip);
    }

    let facts = app.agent_facts(term);
    let gone = facts.weight == Weight::Exited;
    let hidden_need = folded == Some(true) && needs > 0;
    let effective_need = facts.weight == Weight::Need || hidden_need;
    let pad_left = 10.0 + f32::from(row.indent) * INDENT;
    let line = if tall {
        Rect::new(rect.x, rect.y + 6.0, rect.w, 18.0)
    } else {
        rect
    };
    let size = 16.0;
    let icon = Rect::new(
        rect.x + pad_left,
        (if tall {
            rect.y + (rect.h - size) / 2.0
        } else {
            line.y + (line.h - size) / 2.0
        })
        .round(),
        size,
        size,
    );
    app.hits.agents.push((rect.intersect(clip), open));
    if let Some(fold) = fold {
        let area = Rect::new(rect.x + pad_left - 8.0, rect.y, 26.0, rect.h);
        app.hits.agents.push((area.intersect(clip), fold));
    }
    let row_alpha = if gone { 0.62 } else { 1.0 };
    frame.with_opacity(row_alpha, |frame| {
        if hovered && folded.is_some() {
            let dir = if folded == Some(true) {
                crate::icons::Direction::Right
            } else {
                crate::icons::Direction::Down
            };
            let color = if on_fold { chrome.ink } else { chrome.dim };
            crate::icons::chevron(frame, crate::view::center(icon), 7.0, dir, color, clip);
        } else {
            draw_icon(
                frame,
                winc_agent::describe::icon_kind(term),
                icon,
                app.metrics.scale,
                chrome.mute,
                clip,
            );
        }

        let mut right = rect.right() - 10.0;
        let mark_weight = if hidden_need {
            Weight::Need
        } else {
            facts.weight
        };
        let mark_y = if tall {
            rect.y + rect.h / 2.0
        } else {
            line.y + line.h / 2.0
        };
        if mark_weight == Weight::Running {
            app.note_agent_spinner(spinner_rect((right - MARK_INSET, mark_y)), clip);
        }
        right = draw_mark(frame, paint, mark_weight, term.state(), (right, mark_y));
        // 右侧辅助文字：等你处理时只留琥珀圆点；收起有子任务时写数量；否则写经过的时间。
        let small = Font::ui(app.fonts.ui_small);
        let right_row = if tall { rect } else { line };
        let entry = app
            .state
            .agents
            .session_entry(&term.address, term.created_ms);
        if entry.is_some_and(|e| e.pinned) {
            crate::icons::pin(frame, (right - 5.0, mark_y), paint.accent, clip);
            right -= 16.0;
        }
        let remaining = entry.map_or(0, |e| e.wake_ms.saturating_sub(paint.now));
        if !effective_need || remaining > 0 {
            let meta = if remaining > 0 {
                t!("agents-list-remaining", count = remaining.div_ceil(60_000))
            } else if folded == Some(true) && descendants > 0 {
                t!("agents-children-count", count = descendants)
            } else {
                format_elapsed(winc_agent::describe::elapsed_ms(term, paint.now))
            };
            let w = frame.measure(small, &meta);
            if right - w > icon.right() + 72.0 {
                crate::view::ui_text_small(
                    frame,
                    app,
                    right - w,
                    right_row,
                    &meta,
                    chrome.dim,
                    clip,
                );
                right -= w + 7.0;
            }
        }

        let x = icon.right() + 9.0;
        let name =
            winc_agent::describe::job(term).unwrap_or_else(|| winc_agent::describe::name(term));
        let name = match parent.filter(|_| paint.flat) {
            Some(parent) => format!("{name} · {}", t!("agents-dispatched-by", parent = parent)),
            None => name,
        };
        let shown = truncate_text(frame, Font::ui(app.fonts.ui), &name, (right - x).max(0.0));
        let color = if gone {
            chrome.mute
        } else if row.indent == 0 || selected {
            chrome.ink
        } else {
            chrome.mute
        };
        crate::view::ui_text(frame, app, x, line, &shown, color, clip);

        if tall {
            let text = if hidden_need {
                t!("agents-children-need-detail", count = needs)
            } else {
                detail(term, facts.weight)
            };
            let shown = truncate_text(frame, small, &text, (right - x).max(0.0));
            let second = Rect::new(rect.x, rect.y + 25.0, rect.w, 17.0);
            let sub_color = if effective_need {
                chrome.need
            } else {
                chrome.dim
            };
            crate::view::ui_text_small(frame, app, x, second, &shown, sub_color, clip);
        }
    });
}

/// 状态标记的中心到右端的距离（逻辑像素）。
const MARK_INSET: f32 = 6.0;

/// 在 `right` 左边绘制极简状态标记，返回名称可用到的右端。
fn draw_mark(
    frame: &mut Frame<'_>,
    paint: &RowPaint,
    weight: Weight,
    state: State,
    (right, cy): (f32, f32),
) -> f32 {
    let (chrome, clip) = (paint.chrome, paint.clip);
    let at = (right - MARK_INSET, cy);
    match weight {
        Weight::Need => {
            draw_need_dot(frame, chrome, at, matches!(state, State::Error), clip);
        }
        Weight::Running => {
            draw_soft_spinner(frame, chrome.dot, at, paint.spin_turn, clip);
        }
        Weight::Fresh => {
            let dot = Rect::new(at.0 - 3.5, at.1 - 3.5, 7.0, 7.0);
            frame.rect_clipped(dot, 3.5, paint.accent, clip);
        }
        Weight::Quiet if state == State::Done => {
            let check = [
                cpui_render::Stroke::Line(at.0 - 3.6, at.1 + 0.3, at.0 - 1.2, at.1 + 2.7),
                cpui_render::Stroke::Line(at.0 - 1.2, at.1 + 2.7, at.0 + 3.8, at.1 - 2.4),
            ];
            frame.stroke(&check, 1.2, chrome.dim, clip);
        }
        Weight::Quiet | Weight::Exited => return right,
    }
    right - 19.0
}

/// 绘制带柔和光环的琥珀色等待标记（出错时内嵌小叉号以区分）。
pub(in crate::view) fn draw_need_dot(
    frame: &mut Frame<'_>,
    chrome: WorkbenchChrome,
    (cx, cy): (f32, f32),
    is_error: bool,
    clip: Rect,
) {
    let halo = Rect::new(cx - 6.5, cy - 6.5, 13.0, 13.0);
    frame.rect_clipped(halo, 6.5, chrome.need_bg, clip);
    if is_error {
        let cross = [
            cpui_render::Stroke::Line(cx - 2.6, cy - 2.6, cx + 2.6, cy + 2.6),
            cpui_render::Stroke::Line(cx + 2.6, cy - 2.6, cx - 2.6, cy + 2.6),
        ];
        frame.stroke(&cross, 1.35, chrome.need_dot, clip);
    } else {
        let dot = Rect::new(cx - 3.5, cy - 3.5, 7.0, 7.0);
        frame.rect_clipped(dot, 3.5, chrome.need_dot, clip);
    }
}

/// 旋转指示器圆弧中线的半径和线宽（逻辑像素）。
const SPINNER: (f32, f32) = (4.75, 1.5);

/// 中心在 `(cx, cy)` 的旋转指示器占的范围。
pub(in crate::view) fn spinner_rect((cx, cy): (f32, f32)) -> Rect {
    let r = SPINNER.0 + SPINNER.1 / 2.0;
    Rect::new(cx - r, cy - r, r * 2.0, r * 2.0)
}

/// 绘制中性灰的细线旋转指示器（四分之一圆弧，与设计稿一致）。
pub(in crate::view) fn draw_soft_spinner(
    frame: &mut Frame<'_>,
    dot_ink: Color,
    (cx, cy): (f32, f32),
    turn: f32,
    clip: Rect,
) {
    let (r, width) = SPINNER;
    frame.stroke_rounded(
        Rect::new(cx - r, cy - r, r * 2.0, r * 2.0),
        r,
        StrokeStyle::new(width),
        dot_ink.alpha(0.16),
        clip,
    );
    let angle = -std::f32::consts::FRAC_PI_2 + turn * std::f32::consts::TAU;
    let arc = cpui_render::Stroke::Arc(cx, cy, r, angle, angle + std::f32::consts::FRAC_PI_2);
    frame.stroke(&[arc], width, dot_ink.alpha(0.60), clip);
}

/// 绘制「只看改动的文件」一行；数量为 0 时仍可点击，便于退出。
pub(in crate::view) fn draw_changed_toggle(app: &mut App, frame: &mut Frame<'_>) {
    let rect = app.layout.shell.changed;
    if rect.h <= 0.0 {
        return;
    }
    let chrome = WorkbenchChrome::of(&app.palette);
    let target = AgentTarget::ChangedOnly;
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    let on = app.agents.changed_only;
    if hovered {
        frame.rect_clipped(rect, 8.0, chrome.hover, rect);
    }
    let color = if on {
        app.palette.accent
    } else if hovered {
        chrome.mute
    } else {
        chrome.dim
    };
    let count = app.changed_files().len();
    let label = t!("agents-changed-only", count = count);
    crate::view::ui_text_small(frame, app, rect.x + 10.0, rect, &label, color, rect);
    app.hits.agents.push((rect, target));
}

/// 绘制只有改动的文件列表。
pub(in crate::view) fn draw_changed_files(app: &mut App, frame: &mut Frame<'_>) {
    let side = app.layout.sidebar;
    let top = app.layout.shell.changed.bottom() + 4.0;
    let area = Rect::new(side.x, top, side.w, (side.bottom() - top).max(0.0));
    let chrome = WorkbenchChrome::of(&app.palette);
    let files = app.changed_files();
    app.agents.sidebar_area = area;
    app.agents.query_rect = Rect::default();
    let row_h = 26.0;
    let step = row_h + ROW_GAP;
    app.agents.sidebar_content_h = files.len() as f32 * step + 10.0;
    let most = (app.agents.sidebar_content_h - area.h).max(0.0);
    app.agents.sidebar_scroll = app.agents.sidebar_scroll.clamp(0.0, most);
    if files.is_empty() {
        let label = t!("agents-changed-none");
        let w = frame.measure(Font::ui(app.fonts.ui), label);
        let row = Rect::new(area.x, area.y + 28.0, area.w, 24.0);
        let x = area.x + (area.w - w) / 2.0;
        crate::view::ui_text(frame, app, x, row, label, chrome.dim, area);
        return;
    }
    let scroll = app.agents.sidebar_scroll.round();
    let root = app.editor.root().map(std::path::Path::to_path_buf);
    let current = app.editor.active().and_then(|d| d.path.clone());
    for (i, (path, change)) in files.into_iter().enumerate() {
        let y = area.y + i as f32 * step - scroll;
        let row = Rect::new(
            area.x + SIDE_PAD,
            y,
            (area.w - 2.0 * SIDE_PAD).max(0.0),
            row_h,
        );
        if row.intersect(area).h <= 0.0 {
            continue;
        }
        let target = AgentTarget::OpenChanged(path.clone());
        let is_cur = current.as_ref() == Some(&path);
        if is_cur {
            frame.rect_clipped(row, 7.0, chrome.sel, area);
        } else if app.pointer.hover == Hover::Agent(target.key()) {
            frame.rect_clipped(row, 7.0, chrome.hover, area);
        }
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        let letter = change.letter().to_string();
        let small = Font::ui(app.fonts.ui_small);
        let letter_w = frame.measure(small, &letter);
        let change_color = crate::view::workspace::sidebar::git_color(&app.palette, change);
        let right = row.right() - 10.0;
        crate::view::ui_text_small(
            frame,
            app,
            right - letter_w,
            row,
            &letter,
            change_color,
            area,
        );
        let name_right = right - letter_w - 8.0;
        let cy = row.y + row.h / 2.0;
        let x = crate::view::draw_file_icon(frame, app, (row.x + 10.0, cy), &name, area);
        let shown = truncate_text(
            frame,
            Font::ui(app.fonts.ui),
            &name,
            (name_right - x - 6.0).max(0.0),
        );
        let text_color = if is_cur { chrome.ink } else { chrome.mute };
        let end = crate::view::ui_text(frame, app, x + 6.0, row, &shown, text_color, area);
        let dir = (path.parent())
            .map(|dir| {
                root.as_ref()
                    .and_then(|r| dir.strip_prefix(r).ok())
                    .unwrap_or(dir)
            })
            .map_or_else(String::new, |dir| dir.to_string_lossy().into_owned());
        if name_right - end > 40.0 && !dir.is_empty() {
            let dir = truncate_text(frame, small, &dir, name_right - end - 6.0);
            crate::view::ui_text_small(frame, app, end + 6.0, row, &dir, chrome.dim, area);
        }
        app.hits.agents.push((row.intersect(area), target));
    }
    let (at, height) = (app.agents.sidebar_scroll, app.agents.sidebar_content_h);
    if let Some(thumb) = scrollbar_thumb(area, at, height) {
        let look = app.scrollbar_look(ScrollArea::AgentsSidebar, 0, at, Some(area));
        crate::view::draw_thumb(frame, &app.palette, thumb, look);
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
    let ws_pairs = app.agents_workspaces_canon();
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
                    if app.agent_owner_in(&term, &ws_pairs).is_some_and(|owner| {
                        crate::app::agents::ownership::canonical(&owner) == *cur
                    }) {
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
                title: app.agent_scope_title(),
                owner_root: cur_root,
                remote_dot: None,
                diff_badge: None,
                members,
                section: Section::Regular,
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
                        let (root_addr, _, cwd) = crate::app::agents::ownership::root_info(t, reg);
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
                section: Section::Regular,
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
                section: Section::Regular,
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
                        section: Section::Regular,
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
                    section: Section::Regular,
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
                    section: Section::Regular,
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
                    section: Section::Regular,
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
