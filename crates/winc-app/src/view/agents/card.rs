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

/// 会话的路径行：上级 / 自己 · 状态 · 用时，右端是「⋯」菜单。
fn draw_session(app: &mut App, frame: &mut Frame<'_>, bar: Rect, address: &str) {
    let p = &*app.palette;
    let chrome = WorkbenchChrome::of(p);
    let (names, state, elapsed) = {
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
        (names, term.map(winc_agent::Terminal::state), elapsed)
    };

    let more = Rect::new(bar.right() - PAD - 18.0, bar.y + (bar.h - 22.0) / 2.0, 24.0, 22.0);
    let target = AgentTarget::SessionMenu(address.to_owned());
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    if hovered {
        frame.rect_clipped(more, 6.0, chrome.wash2, bar);
    }
    let color = if hovered { p.text } else { p.text_muted };
    icons::more(frame, crate::view::center(more), color, bar);
    app.hits.agents.push((more, target));

    let font = Font::ui(app.fonts.ui_small);
    let clip = Rect::new(bar.x, bar.y, (more.x - 8.0 - bar.x).max(0.0), bar.h);
    let mut x = bar.x + PAD;
    let last = names.len().saturating_sub(1);
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            let at = (x + 8.0, bar.y + bar.h / 2.0);
            icons::chevron(frame, at, 6.5, Direction::Right, p.text_dim, clip);
            x += 16.0;
        }
        let shown = truncate_text(frame, font, name, (clip.right() - x).clamp(0.0, 220.0));
        let color = if i == last {
            p.text_muted
        } else {
            p.text_dim
        };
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
