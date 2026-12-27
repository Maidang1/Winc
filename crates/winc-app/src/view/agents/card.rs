//! 主卡片标签栏下面的路径行：会话显示派发路径和状态，文件显示所在的目录。

use cpui_render::{Font, Frame, Rect};

use super::shell::WorkbenchChrome;
use super::{format_elapsed, now_ms, state_word, truncate_text};
use crate::app::agents::AgentTarget;
use crate::app::{App, Hover};
use crate::icons::{self, Direction};

/// 内容离路径行两端的距离（逻辑像素）。
const PAD: f32 = 18.0;

/// 绘制当前窗格的路径行；`front` 为真时登记可点击的路径段。没有路径行时什么也不做。
pub(in crate::view) fn draw_crumb(app: &mut App, frame: &mut Frame<'_>, front: bool) {
    let bar = app.layout.crumb;
    if bar.h <= 0.0 || bar.w <= 0.0 {
        return;
    }
    frame.surface(bar, app.palette.editor_bg);
    let session = (app.editor.active().map(|d| d.id)).and_then(|id| app.session_address(id));
    if let Some(address) = session {
        draw_session(app, frame, bar, &address);
        return;
    }
    let mut hits = Vec::new();
    let left = Rect::new(bar.x, bar.y, (bar.w - PAD).max(0.0), bar.h);
    let budget = (left.w - PAD).max(0.0);
    crate::view::status::draw_crumb_path(
        app,
        frame,
        (bar, left),
        bar.x + PAD,
        (budget, budget),
        &mut hits,
    );
    if front {
        app.hits.crumbs = hits;
    }
}

/// 「对话 / 终端」分段控件，右端在 `right`；返回它的左端。不支持对话的 agent 不显示。
fn draw_view_toggle(
    app: &mut App,
    frame: &mut Frame<'_>,
    bar: Rect,
    right: f32,
    address: &str,
) -> f32 {
    let id = app.editor.active().map(|doc| doc.id);
    // 已退出会话的输出标签没有终端可切。
    let attached = id.is_some_and(|id| app.agent_address_for_doc(id).is_some());
    if !attached || !app.chat_supported(address) {
        return right;
    }
    let chat = id.is_some_and(|id| app.chat_address(id).is_some());
    let p = std::sync::Arc::clone(&app.palette);
    let font = Font::ui(app.fonts.ui_small);
    let labels = [
        winc_i18n::t!("agents-view-chat"),
        winc_i18n::t!("agents-view-terminal"),
    ];
    let widths = labels.map(|text| frame.measure(font, text).ceil() + 18.0);
    let total = widths[0] + widths[1] + 4.0;
    if right - total < bar.x + 80.0 {
        return right;
    }
    let track = Rect::new(right - total, bar.y + (bar.h - 24.0) / 2.0, total, 24.0);
    let first = Rect::new(track.x + 2.0, track.y + 2.0, widths[0], track.h - 4.0);
    let second = Rect::new(first.right(), first.y, widths[1], first.h);
    let slot = if chat { first } else { second };
    crate::view::controls::segment_track(frame, &p, track, p.editor_bg, Some(slot), bar);
    for (rect, text, to_chat) in [(first, labels[0], true), (second, labels[1], false)] {
        let target = AgentTarget::SessionView {
            address: address.to_owned(),
            chat: to_chat,
        };
        let on = to_chat == chat || app.pointer.hover == Hover::Agent(target.key());
        let color = if on { p.text } else { p.text_muted };
        crate::view::ui_text_small(frame, app, rect.x + 9.0, rect, text, color, bar);
        app.hits.agents.push((rect, target));
    }
    track.x
}

/// 会话的路径行：上级 / 自己 · 状态 · 用时，右端是「⋯」菜单。
fn draw_session(app: &mut App, frame: &mut Frame<'_>, bar: Rect, address: &str) {
    let p = &*std::sync::Arc::clone(&app.palette);
    let chrome = WorkbenchChrome::of(p);
    let (names, state, elapsed, board_link, created) = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let mut names = Vec::new();
        let mut at = reg.get(address);
        // 最多往上找几级：注册表里的上级关系来自外部，可能成环。
        while let Some(term) = at.filter(|_| names.len() < 6) {
            names.push(winc_agent::describe::name(term));
            at = term.parent.as_deref().and_then(|p| reg.get(p));
        }
        names.reverse();
        let term = reg.get(address);
        let elapsed = term.map(|t| format_elapsed(winc_agent::describe::elapsed_ms(t, now_ms())));
        let link = hub
            .boards
            .card_for_address(address)
            .map(|(b, c)| (b.id.clone(), b.name.clone(), c.id.clone()));
        (
            names,
            term.map(winc_agent::Terminal::state),
            elapsed,
            link,
            term.map(|t| t.created_ms),
        )
    };

    let more = Rect::new(
        bar.right() - PAD - 18.0,
        bar.y + (bar.h - 22.0) / 2.0,
        24.0,
        22.0,
    );
    let target = AgentTarget::SessionMenu(address.to_owned());
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    if hovered {
        frame.rect_clipped(more, 6.0, chrome.wash2, bar);
    }
    let color = if hovered { p.text } else { p.text_muted };
    icons::more(frame, crate::view::center(more), color, bar);
    app.hits.agents.push((more, target));

    let end = draw_view_toggle(app, frame, bar, more.x - 8.0, address);
    let font = Font::ui(app.fonts.ui_small);
    let clip = Rect::new(bar.x, bar.y, (end - 8.0 - bar.x).max(0.0), bar.h);
    let mut x = bar.x + PAD;
    if let Some((board_id, board_name, card_id)) = board_link {
        let label = winc_i18n::t!("agents-boards-back-to-board", name = board_name);
        let shown = truncate_text(frame, font, &label, (clip.right() - x).clamp(0.0, 160.0));
        let pw = frame.measure(font, &shown) + 14.0;
        let pill = Rect::new(x, bar.y + (bar.h - 20.0) / 2.0, pw, 20.0);
        let target = AgentTarget::OpenBoardCard {
            board_id,
            card_id: Some(card_id),
        };
        let hov = app.pointer.hover == Hover::Agent(target.key());
        frame.rect_clipped(
            pill,
            6.0,
            if hov { chrome.wash2 } else { chrome.wash },
            clip,
        );
        crate::view::ui_text_small(
            frame,
            app,
            pill.x + 7.0,
            pill,
            &shown,
            if hov { p.text } else { p.text_muted },
            clip,
        );
        app.hits.agents.push((pill, target));
        let at = (pill.right() + 7.0, bar.y + bar.h / 2.0);
        icons::chevron(frame, at, 6.5, Direction::Right, p.text_dim, clip);
        x = pill.right() + 14.0;
    }
    if let Some(entry) = created.and_then(|ms| app.state.agents.session_entry(address, ms)) {
        if entry.pinned && clip.right() - x > 52.0 {
            icons::pin(frame, (x + 5.0, bar.y + bar.h / 2.0), p.accent, clip);
            x += 16.0;
        }
        let remaining = entry.wake_ms.saturating_sub(now_ms());
        let label = if remaining > 0 {
            winc_i18n::t!("agents-list-remaining", count = remaining.div_ceil(60_000))
        } else {
            entry.group.clone()
        };
        if !label.is_empty() && clip.right() - x > 124.0 {
            let shown = truncate_text(frame, font, &label, (clip.right() - x - 94.0).min(132.0));
            x = crate::view::ui_text_small(frame, app, x, bar, &shown, p.accent, clip) + 10.0;
        }
    }
    let last = names.len().saturating_sub(1);
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            let at = (x + 8.0, bar.y + bar.h / 2.0);
            icons::chevron(frame, at, 6.5, Direction::Right, p.text_dim, clip);
            x += 16.0;
        }
        let shown = truncate_text(frame, font, name, (clip.right() - x).clamp(0.0, 220.0));
        let color = if i == last { p.text_muted } else { p.text_dim };
        x = crate::view::ui_text_small(frame, app, x, bar, &shown, color, clip);
    }
    let Some(state) = state else { return };
    let color = if state.needs_attention() {
        chrome.need
    } else {
        p.text_dim
    };
    x = crate::view::ui_text_small(frame, app, x + 10.0, bar, state_word(state), color, clip);
    if let Some(elapsed) = elapsed {
        let text = format!("· {elapsed}");
        crate::view::ui_text_small(frame, app, x + 5.0, bar, &text, p.text_dim, clip);
    }
}
