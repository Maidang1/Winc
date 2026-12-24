//! Agent 看板、派发树面板与内置 SVG 图标绘制。

pub(crate) mod board;
pub(crate) mod node;
pub(crate) mod overview;
pub(crate) mod rail;
pub(crate) mod tree_panel;

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use cpui_render::{Color, Frame, Rect};
use winc_agent::State;
use winc_i18n::t;
use winc_preview::image::Pixels;
use winc_preview::svg::Drawing;
use winc_theme::Palette;

const CLAUDE_SVG: &[u8] = include_bytes!("agents/icons/claude.svg");
const CODEX_SVG: &[u8] = include_bytes!("agents/icons/codex.svg");
const ANTIGRAVITY_SVG: &[u8] = include_bytes!("agents/icons/antigravity.svg");

/// 从现有主题派生的看板颜色，无需改动主题文件格式。
#[derive(Debug, Clone, Copy)]
pub(crate) struct AgentColors {
    pub(crate) bg: Color,
    pub(crate) card: Color,
    pub(crate) border: Color,
    pub(crate) wire: Color,
    pub(crate) ghost_border: Color,
    pub(crate) accent: Color,
    pub(crate) ok: Color,
    pub(crate) warn: Color,
    pub(crate) err: Color,
    pub(crate) warn_bg: Color,
    pub(crate) warn_border: Color,
    pub(crate) err_bg: Color,
    pub(crate) err_border: Color,
    pub(crate) hover: Color,
    pub(crate) selected: Color,
    pub(crate) text: Color,
    pub(crate) muted: Color,
    pub(crate) soft: Color,
}

impl AgentColors {
    /// 由当前主题调色板派生看板所需的全部语义色。
    pub(crate) fn of(p: &Palette) -> Self {
        let bg = p.editor_bg;
        let text = p.text;
        let card = if p.dark {
            bg.mix(text, 0.055)
        } else {
            bg.mix(Color::hex(0xFFFFFF), 0.7)
        };
        let border = bg.mix(text, if p.dark { 0.16 } else { 0.14 });
        let wire = bg.mix(text, if p.dark { 0.28 } else { 0.26 });
        let ghost_border = bg.mix(text, if p.dark { 0.20 } else { 0.18 });
        let ok = p.git_added;
        let warn = p.warning;
        let err = p.error;
        let warn_bg = card.mix(warn, if p.dark { 0.14 } else { 0.10 });
        let warn_border = border.mix(warn, 0.55);
        let err_bg = card.mix(err, if p.dark { 0.14 } else { 0.10 });
        let err_border = border.mix(err, 0.55);
        Self {
            bg,
            card,
            border,
            wire,
            ghost_border,
            accent: p.accent,
            ok,
            warn,
            err,
            warn_bg,
            warn_border,
            err_bg,
            err_border,
            hover: p.hover,
            selected: card.mix(p.accent, if p.dark { 0.18 } else { 0.10 }),
            text,
            muted: p.text_muted,
            soft: p.text_dim,
        }
    }

    /// 返回状态对应的强调色。
    pub(crate) fn state_color(self, state: State) -> Color {
        match state {
            State::Working => self.accent,
            State::Blocked(_) => self.warn,
            State::Error => self.err,
            State::Done => self.ok,
            State::Idle | State::Unreported | State::Unknown | State::Exited => self.soft,
        }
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

/// 若总览已打开，绘制「所有工作区」总览窗口（含左侧工作区栏、状态栏、窗口按钮和浮层）并返回 `true`。
pub(in crate::view) fn draw_overview_if_open(
    app: &mut crate::app::App,
    frame: &mut Frame<'_>,
    partial: bool,
) -> bool {
    if !app.agents.overview || !app.agents_enabled() {
        return false;
    }
    overview::draw_overview(app, frame);
    rail::draw_rail(app, frame);
    if !partial || frame.damaged(app.layout.status) {
        super::status::draw_status(app, frame);
    }
    super::workspace::top_bar::draw_window_controls(app, frame);
    super::draw_notices(app, frame);
    super::draw_modal(app, frame);
    true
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

/// 绘制与设计稿 `I.tree` 一致的派发树图标（左侧 1 个节点连向右侧 2 个子节点）。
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

/// 绘制与设计稿 `mark(s)` 一致的状态图标（旋转圆弧 / 琥珀感叹号 / 对勾 / 叉号 / 空心圈 / 横杠）。
pub(crate) fn draw_status_mark(
    frame: &mut Frame<'_>,
    state: State,
    center: (f32, f32),
    turn: f32,
    colors: AgentColors,
    clip: Rect,
) {
    let (cx, cy) = center;
    let color = colors.state_color(state);
    match state {
        State::Working => {
            crate::icons::spinner(frame, (cx, cy), 4.8, turn, color, clip);
        }
        State::Blocked(_) => {
            let dot = Rect::new(cx - 6.0, cy - 6.0, 12.0, 12.0);
            frame.rect_clipped(dot, 6.0, color, clip);
            let lines = [
                cpui_render::Stroke::Line(cx, cy - 3.3, cx, cy + 0.8),
                cpui_render::Stroke::Line(cx, cy + 2.8, cx, cy + 3.2),
            ];
            frame.stroke(&lines, 1.6, colors.card, clip);
        }
        State::Done => {
            let check = [
                cpui_render::Stroke::Line(cx - 4.0, cy + 0.2, cx - 1.2, cy + 3.2),
                cpui_render::Stroke::Line(cx - 1.2, cy + 3.2, cx + 4.2, cy - 3.0),
            ];
            frame.stroke(&check, 1.6, color, clip);
        }
        State::Error => {
            let cross = [
                cpui_render::Stroke::Line(cx - 3.4, cy - 3.4, cx + 3.4, cy + 3.4),
                cpui_render::Stroke::Line(cx + 3.4, cy - 3.4, cx - 3.4, cy + 3.4),
            ];
            frame.stroke(&cross, 1.6, color, clip);
        }
        State::Exited => {
            let dash = [cpui_render::Stroke::Line(cx - 3.5, cy, cx + 3.5, cy)];
            frame.stroke(&dash, 1.6, color, clip);
        }
        State::Idle | State::Unreported | State::Unknown => {
            let ring = cpui_render::Stroke::rounded_rect(Rect::new(cx - 4.5, cy - 4.5, 9.0, 9.0), 4.5);
            frame.stroke(&ring, 1.3, color, clip);
        }
    }
}

/// 测量双色 `+added −deleted` 改动徽章的逻辑宽度。
pub(crate) fn measure_diff_badge(
    app: &crate::app::App,
    frame: &mut Frame<'_>,
    badge: &crate::app::agents::changes::ChangesBadge,
) -> f32 {
    let font = cpui_render::Font::mono((app.fonts.ui_small - 0.5).max(10.0));
    let ufont = cpui_render::Font::ui(app.fonts.ui_small);
    let skip_zero = badge.added == 0 && badge.deleted == 0 && badge.untracked > 0;
    let mut w = 0.0;
    if !skip_zero {
        let add = format!("+{}", badge.added);
        let del = format!("−{}", badge.deleted);
        w = frame.measure(font, &add) + 5.0 + frame.measure(font, &del);
    }
    if badge.untracked > 0 {
        let label = t!("agents-changes-untracked", count = badge.untracked);
        let extra = if skip_zero {
            label
        } else {
            format!(" · {label}")
        };
        w += frame.measure(ufont, &extra);
    }
    if badge.includes_committed {
        let extra = format!(" · {}", t!("agents-changes-committed"));
        w += frame.measure(ufont, &extra);
    }
    if badge.shared {
        let extra = format!(" · {}", t!("agents-changes-shared"));
        w += frame.measure(ufont, &extra);
    }
    w
}

/// 绘制双色等宽 `+added`（绿）`−deleted`（红）改动徽章。
pub(crate) fn draw_diff_badge(
    app: &crate::app::App,
    frame: &mut Frame<'_>,
    colors: AgentColors,
    x: f32,
    baseline_y: f32,
    badge: &crate::app::agents::changes::ChangesBadge,
    clip: Rect,
) -> f32 {
    let mfont = cpui_render::Font::mono((app.fonts.ui_small - 0.5).max(10.0));
    let ufont = cpui_render::Font::ui(app.fonts.ui_small);
    let skip_zero = badge.added == 0 && badge.deleted == 0 && badge.untracked > 0;
    let mut cx = x;
    if !skip_zero {
        let add = format!("+{}", badge.added);
        let del = format!("−{}", badge.deleted);
        frame.text(mfont, (cx, baseline_y), &add, colors.ok, clip);
        cx += frame.measure(mfont, &add) + 5.0;
        frame.text(mfont, (cx, baseline_y), &del, colors.err, clip);
        cx += frame.measure(mfont, &del);
    }
    if badge.untracked > 0 {
        let label = t!("agents-changes-untracked", count = badge.untracked);
        let extra = if skip_zero {
            label
        } else {
            format!(" · {label}")
        };
        frame.text(ufont, (cx, baseline_y), &extra, colors.muted, clip);
        cx += frame.measure(ufont, &extra);
    }
    if badge.includes_committed {
        let extra = format!(" · {}", t!("agents-changes-committed"));
        frame.text(ufont, (cx, baseline_y), &extra, colors.soft, clip);
        cx += frame.measure(ufont, &extra);
    }
    if badge.shared {
        let extra = format!(" · {}", t!("agents-changes-shared"));
        frame.text(ufont, (cx, baseline_y), &extra, colors.soft, clip);
        cx += frame.measure(ufont, &extra);
    }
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

/// 绘制编辑区中的 Agent 看板或带信息栏与派发树面板的 agent 终端；已处理时返回 `true`。
pub(in crate::view) fn draw_editor_agent(app: &mut crate::app::App, frame: &mut Frame<'_>) -> bool {
    if app.editor.active().is_some_and(|doc| doc.agents) {
        board::draw_board(app, frame);
        return true;
    }
    let Some(doc_id) = app.editor.active().filter(|doc| doc.terminal).map(|d| d.id) else {
        return false;
    };
    let orig = app.layout.editor;
    let addr = app.agent_address_for_doc(doc_id).map(str::to_owned);
    if let Some(addr) = addr {
        let show_panel = app.agents_dispatch_panel_visible();
        let term_outer = if show_panel {
            tree_panel::draw_dispatch_panel(app, frame, orig, &addr)
        } else {
            orig
        };
        let header_h = winc_layout::agents::TERM_HEADER_H.min(term_outer.h);
        let header = Rect::new(term_outer.x, term_outer.y, term_outer.w, header_h);
        draw_agent_term_header(app, frame, header, &addr, show_panel);
        // 不修改 `app.layout.editor`：`editor_terminal_area()` 会自行扣除派发树面板与信息栏，避免二次扣减。
        super::terminal::draw_editor_terminal(app, frame);
    } else {
        super::terminal::draw_editor_terminal(app, frame);
    }
    true
}

/// 绘制 Agent 终端顶部的 `42px` 信息栏：品牌图标、名称、种类、工作树、父级以及「查看改动」「派发树」按钮。
fn draw_agent_term_header(
    app: &mut crate::app::App,
    frame: &mut Frame<'_>,
    header: Rect,
    addr: &str,
    panel_open: bool,
) {
    let p = app.palette.clone();
    let colors = AgentColors::of(&p);
    frame.surface(header, colors.bg);
    frame.rect_clipped(
        Rect::new(header.x, header.bottom() - 1.0, header.w, 1.0),
        0.0,
        colors.border,
        header,
    );

    let (icon_kind, name, meta, badge, eligible) = {
        let hub = app.agents_hub();
        let hub = hub.borrow();
        let reg = hub.registry();
        let Some(term) = reg.get(addr) else {
            return;
        };
        let name = winc_agent::describe::name(term);
        let kind = winc_agent::describe::kind(term);
        let cwd_label = term
            .foreground
            .as_ref()
            .map_or(term.cwd.as_path(), |fg| fg.cwd.as_path())
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut meta = match term.machine() {
            Some(machine) => format!("{machine} · {kind} · {cwd_label}"),
            None => format!("{kind} · {cwd_label}"),
        };
        if let Some(parent_addr) = term.parent.as_deref() {
            let parent_name = reg
                .get(parent_addr)
                .map_or_else(|| parent_addr.to_owned(), winc_agent::describe::name);
            meta.push_str(&format!(" · 由 {parent_name} 派发"));
        }
        let wt_counts = crate::app::agents::changes::worktree_counts(reg, &hub.changes);
        let badge = crate::app::agents::changes::node_badge(term, &hub.changes, &wt_counts);
        let eligible = winc_agent::tree::is_candidate(term, reg.terminals());
        (winc_agent::describe::icon_kind(term), name, meta, badge, eligible)
    };

    let ui_font = cpui_render::Font::ui(app.fonts.ui);
    let small_font = cpui_render::Font::ui(app.fonts.ui_small);
    let base_y = header.y + (header.h + app.metrics.ui.ascent * 0.72) / 2.0;
    let sbase_y = header.y + (header.h + small_ascent(app) * 0.72) / 2.0;

    let icon_rect = Rect::new(header.x + 14.0, (header.y + (header.h - 18.0) / 2.0).round(), 18.0, 18.0);
    draw_icon(frame, icon_kind, icon_rect, app.metrics.scale, colors.muted, header);
    let mut x = icon_rect.right() + 9.0;
    frame.text(ui_font, (x, base_y), &name, colors.text, header);
    x += frame.measure(ui_font, &name) + 10.0;

    let mut right = header.right() - 12.0;
    let btn_h = 28.0;
    let btn_y = (header.y + (header.h - btn_h) / 2.0).round();

    if eligible && !panel_open {
        let label = t!("agents-dispatch-tree");
        let w = frame.measure(small_font, label) + 40.0;
        let rect = Rect::new((right - w).max(x + 8.0), btn_y, w, btn_h);
        let target = crate::app::agents::AgentTarget::PanelToggle;
        let hovered = app.pointer.hover == crate::app::Hover::Agent(target.key());
        frame.rect_clipped(rect, 7.0, if hovered { colors.hover } else { colors.card }, header);
        draw_rounded_border(frame, rect, 7.0, colors.border, header);
        draw_tree_icon(frame, (rect.x + 16.0, rect.y + rect.h / 2.0), 14.0, colors.muted, header);
        frame.text(small_font, (rect.x + 28.0, sbase_y), label, colors.text, header);
        app.hits.agents.push((rect, target));
        right = rect.x - 8.0;
    }

    if let Some(badge) = badge {
        let prefix = "查看改动 ";
        let pw = frame.measure(small_font, prefix);
        let bw = measure_diff_badge(app, frame, &badge);
        let w = pw + bw + 20.0;
        let rect = Rect::new((right - w).max(x + 8.0), btn_y, w, btn_h);
        let target = crate::app::agents::AgentTarget::Changes(addr.to_owned());
        let hovered = app.pointer.hover == crate::app::Hover::Agent(target.key());
        frame.rect_clipped(rect, 7.0, if hovered { colors.hover } else { colors.card }, header);
        draw_rounded_border(frame, rect, 7.0, colors.border, header);
        frame.text(small_font, (rect.x + 10.0, sbase_y), prefix, colors.text, header);
        draw_diff_badge(app, frame, colors, rect.x + 10.0 + pw, sbase_y, &badge, header);
        app.hits.agents.push((rect, target));
        right = rect.x - 8.0;
    }

    let meta_max = (right - x - 10.0).max(0.0);
    if meta_max > 40.0 {
        let shown = node::truncate_text(frame, small_font, &meta, meta_max);
        frame.text(small_font, (x, sbase_y), &shown, colors.muted, header);
    }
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

/// 绘制 1 像素虚线矩形边框（用于已结束的父节点和空态示意图）。
pub(crate) fn draw_dashed_rect(
    frame: &mut Frame<'_>,
    rect: Rect,
    color: Color,
    clip: Rect,
) {
    let dash: f32 = 4.0;
    let gap: f32 = 3.0;
    let step = dash + gap;
    let mut x = rect.x;
    while x < rect.right() {
        let w = dash.min(rect.right() - x);
        frame.rect_clipped(Rect::new(x, rect.y, w, 1.0), 0.0, color, clip);
        frame.rect_clipped(Rect::new(x, rect.bottom() - 1.0, w, 1.0), 0.0, color, clip);
        x += step;
    }
    let mut y = rect.y;
    while y < rect.bottom() {
        let h = dash.min(rect.bottom() - y);
        frame.rect_clipped(Rect::new(rect.x, y, 1.0, h), 0.0, color, clip);
        frame.rect_clipped(Rect::new(rect.right() - 1.0, y, 1.0, h), 0.0, color, clip);
        y += step;
    }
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
