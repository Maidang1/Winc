//! Agent 侧栏列表、工作区栏、派发树面板与内置 SVG 图标绘制。

pub(crate) mod rail;
pub(crate) mod sidebar;
pub(crate) mod tree_panel;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use cpui_render::{Color, Font, Frame, Rect};
use winc_agent::State;
use winc_i18n::t;
use winc_preview::image::Pixels;
use winc_preview::svg::Drawing;
use winc_theme::Palette;

const CLAUDE_SVG: &[u8] = include_bytes!("agents/icons/claude.svg");
const CODEX_SVG: &[u8] = include_bytes!("agents/icons/codex.svg");
const ANTIGRAVITY_SVG: &[u8] = include_bytes!("agents/icons/antigravity.svg");

/// 从现有主题派生的 Agent 语义色（适配明暗两套主题）。
#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentColors {
    pub(crate) bg: Color,
    pub(crate) card: Color,
    pub(crate) border: Color,
    pub(crate) edge: Color,
    pub(crate) wire: Color,
    pub(crate) run: Color,
    pub(crate) ok: Color,
    pub(crate) warn: Color,
    pub(crate) err: Color,
    pub(crate) warn_bg: Color,
    pub(crate) warn_border: Color,
    pub(crate) hover: Color,
    pub(crate) selected: Color,
    pub(crate) text: Color,
    pub(crate) muted: Color,
    pub(crate) soft: Color,
}

impl AgentColors {
    /// 由当前主题调色板派生所需的全部语义色。
    pub(crate) fn of(p: &Palette) -> Self {
        let bg = p.editor_bg;
        let text = p.text;
        let card = if p.dark {
            bg.mix(text, 0.065)
        } else {
            bg.mix(Color::hex(0x000000), 0.045)
        };
        let border = p.border;
        let edge = bg.mix(text, if p.dark { 0.18 } else { 0.16 });
        let wire = bg.mix(text, if p.dark { 0.30 } else { 0.28 });
        let ok = p.git_added;
        let warn = p.warning;
        let err = p.error;
        let warn_bg = bg.mix(warn, if p.dark { 0.12 } else { 0.10 });
        let warn_border = border.mix(warn, 0.55);
        let selected = bg.mix(text, if p.dark { 0.13 } else { 0.09 });
        Self {
            bg,
            card,
            border,
            edge,
            wire,
            run: p.accent,
            ok,
            warn,
            err,
            warn_bg,
            warn_border,
            hover: p.hover,
            selected,
            text,
            muted: p.text_muted,
            soft: p.text_dim,
        }
    }

    /// 返回状态对应的强调色。
    pub(crate) fn state_color(self, state: State) -> Color {
        match state {
            State::Working => self.run,
            State::Blocked(_) => self.warn,
            State::Error => self.err,
            State::Done => self.ok,
            State::Idle | State::Unreported | State::Unknown | State::Exited => self.soft,
        }
    }

    /// 返回在选中底色上提高中性态对比度的配色（将 `soft` 提亮为 `muted`）。
    pub(crate) fn on_selected(mut self) -> Self {
        self.soft = self.muted;
        self
    }
}

struct IconCache {
    drawings: HashMap<&'static str, Drawing>,
    pixels: HashMap<(&'static str, u32), Arc<Pixels>>,
}

impl IconCache {
    fn new() -> Self {
        Self {
            drawings: HashMap::new(),
            pixels: HashMap::new(),
        }
    }

    fn get(&mut self, kind: &'static str, edge: u32) -> Option<Arc<Pixels>> {
        let edge = edge.max(1);
        if let Some(cached) = self.pixels.get(&(kind, edge)) {
            return Some(Arc::clone(cached));
        }
        if !self.drawings.contains_key(kind) {
            let bytes = match kind {
                "claude" => CLAUDE_SVG,
                "codex" => CODEX_SVG,
                "antigravity" => ANTIGRAVITY_SVG,
                _ => return None,
            };
            let text = std::str::from_utf8(bytes).ok()?;
            let drawing = Drawing::parse_icon(text)
                .or_else(|_| Drawing::parse(text, None, None))
                .ok()?;
            self.drawings.insert(kind, drawing);
        }
        let drawing = self.drawings.get(kind)?;
        let px = Arc::new(drawing.render(edge, edge));
        self.pixels.insert((kind, edge), Arc::clone(&px));
        Some(px)
    }
}

thread_local! {
    static ICON_CACHE: RefCell<IconCache> = RefCell::new(IconCache::new());
}

/// 在 `rect` 中绘制 agent 图标；没有内置图标时退回通用终端图标。
pub(crate) fn draw_icon(
    frame: &mut Frame<'_>,
    kind: Option<&'static str>,
    rect: Rect,
    scale: f32,
    color: Color,
    clip: Rect,
) {
    let px_edge = (rect.w.max(rect.h) * scale.max(1.0)).round().max(1.0) as u32;
    if let Some(k) = kind
        && let Some(pixels) = ICON_CACHE.with(|cache| cache.borrow_mut().get(k, px_edge))
    {
        frame.pixels_scaled(rect, pixels.width, pixels.height, &pixels.rgba, clip);
        return;
    }
    let center = (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    crate::icons::terminal(frame, center, color, clip);
}

/// 返回状态的本地化短文案。
pub(crate) fn state_word(state: State) -> &'static str {
    match state {
        State::Working => t!("agents-state-working"),
        State::Blocked(_) => t!("agents-state-blocked"),
        State::Done => t!("agents-state-done"),
        State::Error => t!("agents-state-error"),
        State::Idle => t!("agents-state-idle"),
        State::Unreported => t!("agents-state-unreported"),
        State::Unknown => t!("agents-state-unknown"),
        State::Exited => t!("agents-state-exited"),
    }
}

/// 格式化经过的毫秒数为简洁文字（刚刚、N 分、N 时、N 天）。
pub(crate) fn format_elapsed(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        return t!("agents-time-now").to_owned();
    }
    let mins = secs / 60;
    if mins < 60 {
        return t!("agents-time-min", count = mins);
    }
    let hours = mins / 60;
    if hours < 24 {
        return t!("agents-time-hour", count = hours);
    }
    let days = hours / 24;
    t!("agents-time-day", count = days)
}

/// 返回当前系统 Unix 毫秒时间戳。
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 按小字号与正文字号之比估算小字号 ascent。
pub(crate) fn small_ascent(app: &crate::app::App) -> f32 {
    app.metrics.ui.ascent * (app.fonts.ui_small / app.fonts.ui.max(1.0))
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

/// 绘制简洁的服务器/SSH 远端主机图标（上下两层机架框加状态圆点）。
pub(crate) fn draw_server_icon(
    frame: &mut Frame<'_>,
    center: (f32, f32),
    size: f32,
    color: Color,
    clip: Rect,
) {
    let s = size / 16.0;
    let x0 = center.0 - size / 2.0;
    let y0 = center.1 - size / 2.0;
    let sw = (1.25 * s).max(1.0);
    let style = cpui_render::StrokeStyle::new(sw);
    let top = Rect::new(x0 + 1.5 * s, y0 + 2.5 * s, 13.0 * s, 4.6 * s);
    let bot = Rect::new(x0 + 1.5 * s, y0 + 8.9 * s, 13.0 * s, 4.6 * s);
    frame.stroke_rounded(top, (1.4 * s).max(0.8), style, color, clip);
    frame.stroke_rounded(bot, (1.4 * s).max(0.8), style, color, clip);
    let dot = (1.4 * s).max(1.2);
    frame.rect_clipped(
        Rect::new(x0 + 3.6 * s, y0 + 4.8 * s - dot / 2.0, dot, dot),
        dot / 2.0,
        color,
        clip,
    );
    frame.rect_clipped(
        Rect::new(x0 + 3.6 * s, y0 + 11.2 * s - dot / 2.0, dot, dot),
        dot / 2.0,
        color,
        clip,
    );
}

/// 绘制与原型一致的派发树图标（左侧 1 个节点连向右侧 2 个子节点）。
pub(crate) fn draw_tree_icon(
    frame: &mut Frame<'_>,
    center: (f32, f32),
    size: f32,
    color: Color,
    clip: Rect,
) {
    let s = size / 16.0;
    let x0 = center.0 - size / 2.0;
    let y0 = center.1 - size / 2.0;
    let left_box = Rect::new(x0 + 1.5 * s, y0 + 5.5 * s, 4.5 * s, 5.0 * s);
    let top_box = Rect::new(x0 + 10.0 * s, y0 + 2.0 * s, 4.5 * s, 4.5 * s);
    let bot_box = Rect::new(x0 + 10.0 * s, y0 + 9.5 * s, 4.5 * s, 4.5 * s);
    let sw = (1.3 * s).max(1.0);
    let r = (1.2 * s).max(0.8);
    let style = cpui_render::StrokeStyle::new(sw);
    frame.stroke_rounded(left_box, r, style, color, clip);
    frame.stroke_rounded(top_box, r, style, color, clip);
    frame.stroke_rounded(bot_box, r, style, color, clip);
    let strokes = [
        cpui_render::Stroke::Line(x0 + 6.0 * s, y0 + 8.0 * s, x0 + 8.0 * s, y0 + 8.0 * s),
        cpui_render::Stroke::Line(x0 + 8.0 * s, y0 + 4.25 * s, x0 + 8.0 * s, y0 + 11.75 * s),
        cpui_render::Stroke::Line(x0 + 8.0 * s, y0 + 4.25 * s, x0 + 10.0 * s, y0 + 4.25 * s),
        cpui_render::Stroke::Line(x0 + 8.0 * s, y0 + 11.75 * s, x0 + 10.0 * s, y0 + 11.75 * s),
    ];
    frame.stroke(&strokes, sw, color, clip);
}

/// 绘制与原型 `side` 一致的并排图标（圆角矩形加 1/3 处竖分割线）。
pub(crate) fn draw_split_icon(
    frame: &mut Frame<'_>,
    center: (f32, f32),
    size: f32,
    color: Color,
    clip: Rect,
) {
    let s = size / 16.0;
    let x0 = center.0 - size / 2.0;
    let y0 = center.1 - size / 2.0;
    let sw = (1.3 * s).max(1.0);
    let box_rect = Rect::new(x0 + 2.0 * s, y0 + 3.0 * s, 12.0 * s, 10.0 * s);
    frame.stroke_rounded(box_rect, (1.5 * s).max(0.8), cpui_render::StrokeStyle::new(sw), color, clip);
    frame.stroke(
        &[cpui_render::Stroke::Line(
            x0 + 6.0 * s,
            y0 + 3.0 * s,
            x0 + 6.0 * s,
            y0 + 13.0 * s,
        )],
        sw,
        color,
        clip,
    );
}

/// 绘制与原型一致的状态图标（旋转圆弧 / 空心圆感叹号 / 对勾 / 叉号 / 空心圈 / 横杠）。
pub(crate) fn draw_status_mark(
    frame: &mut Frame<'_>,
    state: State,
    center: (f32, f32),
    size: f32,
    turn: f32,
    colors: AgentColors,
    clip: Rect,
) {
    let (cx, cy) = center;
    let s = size / 16.0;
    let sw = (1.35 * s).max(1.1);
    let color = colors.state_color(state);
    match state {
        State::Working => {
            crate::icons::spinner(frame, (cx, cy), (5.2 * s).max(3.6), turn, color, clip);
        }
        State::Blocked(_) => {
            let r = 5.5 * s;
            let ring = cpui_render::Stroke::rounded_rect(
                Rect::new(cx - r, cy - r, r * 2.0, r * 2.0),
                r,
            );
            frame.stroke(&ring, sw, color, clip);
            let lines = [
                cpui_render::Stroke::Line(cx, cy - 3.0 * s, cx, cy + 0.6 * s),
                cpui_render::Stroke::Line(cx, cy + 2.7 * s, cx, cy + 3.0 * s),
            ];
            frame.stroke(&lines, sw, color, clip);
        }
        State::Done => {
            let check = [
                cpui_render::Stroke::Line(cx - 4.8 * s, cy + 0.4 * s, cx - 1.6 * s, cy + 3.6 * s),
                cpui_render::Stroke::Line(cx - 1.6 * s, cy + 3.6 * s, cx + 5.0 * s, cy - 3.2 * s),
            ];
            frame.stroke(&check, sw, color, clip);
        }
        State::Error => {
            let cross = [
                cpui_render::Stroke::Line(cx - 3.6 * s, cy - 3.6 * s, cx + 3.6 * s, cy + 3.6 * s),
                cpui_render::Stroke::Line(cx + 3.6 * s, cy - 3.6 * s, cx - 3.6 * s, cy + 3.6 * s),
            ];
            frame.stroke(&cross, sw, color, clip);
        }
        State::Exited => {
            let dash = [cpui_render::Stroke::Line(cx - 3.8 * s, cy, cx + 3.8 * s, cy)];
            frame.stroke(&dash, sw, color, clip);
        }
        State::Idle | State::Unreported | State::Unknown => {
            let r = 4.6 * s;
            let ring = cpui_render::Stroke::rounded_rect(
                Rect::new(cx - r, cy - r, r * 2.0, r * 2.0),
                r,
            );
            frame.stroke(&ring, sw, color, clip);
        }
    }
}

/// 测量双色 `+added −deleted` 改动数字的逻辑宽度（不含额外后缀）。
pub(crate) fn measure_diff_nums(
    app: &crate::app::App,
    frame: &mut Frame<'_>,
    badge: &crate::app::agents::changes::ChangesBadge,
) -> f32 {
    let font = cpui_render::Font::ui(app.fonts.ui_small);
    if badge.added == 0 && badge.deleted == 0 && badge.untracked > 0 {
        let label = t!("agents-changes-untracked", count = badge.untracked);
        return frame.measure(font, &label);
    }
    let add = format!("+{}", badge.added);
    let del = format!("−{}", badge.deleted);
    frame.measure(font, &add) + 4.0 + frame.measure(font, &del)
}

/// 绘制双色 `+added`（绿）`−deleted`（红）改动数字，返回绘出宽度。
pub(crate) fn draw_diff_nums(
    app: &crate::app::App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    x: f32,
    baseline_y: f32,
    badge: &crate::app::agents::changes::ChangesBadge,
    clip: Rect,
) -> f32 {
    let font = cpui_render::Font::ui(app.fonts.ui_small);
    if badge.added == 0 && badge.deleted == 0 && badge.untracked > 0 {
        let label = t!("agents-changes-untracked", count = badge.untracked);
        frame.text(font, (x, baseline_y), &label, colors.muted, clip);
        return frame.measure(font, &label);
    }
    let add = format!("+{}", badge.added);
    let del = format!("−{}", badge.deleted);
    let mut cx = x;
    frame.text(font, (cx, baseline_y), &add, colors.ok, clip);
    cx += frame.measure(font, &add) + 4.0;
    frame.text(font, (cx, baseline_y), &del, colors.err, clip);
    cx += frame.measure(font, &del);
    cx - x
}

/// 绘制圆角 1 像素边框。
pub(crate) fn draw_rounded_border(
    frame: &mut Frame<'_>,
    rect: Rect,
    radius: f32,
    color: Color,
    clip: Rect,
) {
    frame.stroke_rounded(
        rect.inset(0.5, 0.5),
        (radius - 0.5).max(0.0),
        cpui_render::StrokeStyle::new(1.0),
        color,
        clip,
    );
}

/// 绘制编辑区中的 Agent 终端（多节点时右侧附紧凑派发树面板，无 42px 二级信息栏）；已处理时返回 `true`。
pub(in crate::view) fn draw_editor_agent(app: &mut crate::app::App, frame: &mut Frame<'_>) -> bool {
    let Some(doc_id) = app.editor.active().filter(|doc| doc.terminal).map(|d| d.id) else {
        return false;
    };
    let orig = app.layout.editor;
    if let Some(addr) = app.agent_address_for_doc(doc_id).map(str::to_owned)
        && app.agents_dispatch_panel_visible()
    {
        tree_panel::draw_dispatch_panel(app, frame, orig, &addr);
    }
    // `editor_terminal_area()` 会自行扣除派发树面板宽度，避免二次扣减。
    super::terminal::draw_editor_terminal(app, frame);
    true
}

/// 返回已断开/已结束的 agent 终端底部的提示文案与颜色。
pub(in crate::view) fn agent_end_note(app: &crate::app::App, addr: &str) -> (String, Color) {
    let live = app
        .agents_hub()
        .borrow()
        .registry()
        .get(addr)
        .is_some_and(|t| t.live);
    let text = if live {
        t!("agents-terminal-detached")
    } else {
        t!("agents-terminal-ended")
    };
    (text.to_owned(), app.palette.text_dim)
}

/// 返回已断开/已结束的 agent 终端按钮文案；已结束时不显示按钮返回 `None`。
pub(in crate::view) fn agent_end_button(app: &crate::app::App, addr: &str) -> Option<&'static str> {
    let live = app
        .agents_hub()
        .borrow()
        .registry()
        .get(addr)
        .is_some_and(|t| t.live);
    live.then(|| t!("agents-terminal-reconnect"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_svg_icons_parse_and_render_pixels() {
        ICON_CACHE.with(|cache| {
            let mut cache = cache.borrow_mut();
            for kind in ["claude", "codex", "antigravity"] {
                for edge in [20, 40] {
                    let px = cache
                        .get(kind, edge)
                        .unwrap_or_else(|| panic!("{kind} icon failed to render at {edge}px"));
                    assert_eq!(px.width, edge);
                    assert_eq!(px.height, edge);
                    assert!(
                        px.rgba.as_chunks::<4>().0.iter().any(|c| c[3] > 0),
                        "{kind} icon rendered empty alpha at {edge}px"
                    );
                }
            }
        });
    }
}
