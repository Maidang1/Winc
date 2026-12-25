//! 工作台外壳：窗口底色、主卡片阴影与描边，以及侧栏的头部、命令框、分段控件和底栏。

use cpui_render::{Color, ColorStop, Font, Frame, GradientShape, Rect, StrokeStyle};
use winc_i18n::t;
use winc_layout::SidebarView;
use winc_layout::agents::shell::footer_parts;
use winc_theme::Palette;
use winc_theme::tint::Tint;

use super::truncate_text;
use crate::app::agents::AgentTarget;
use crate::app::agents::spaces::SpaceKind;
use crate::app::{App, Hover};
use crate::icons::{self, Direction};

/// 控件与列表行的圆角（逻辑像素）。
const RADIUS: f32 = 9.0;
/// 卡片圆角（逻辑像素）。
const CARD_RADIUS: f32 = 9.0;
/// 底栏图标按钮圆角（逻辑像素）。
const ICON_RADIUS: f32 = 8.0;

/// 与 `prototypes/noel-workbench.html` 对齐的侧栏与卡片配色令牌。
#[derive(Debug, Clone, Copy)]
pub(in crate::view) struct WorkbenchChrome {
    /// 侧栏主文字（`--f-ink`）。
    pub(in crate::view) ink: Color,
    /// 侧栏次要文字（`--f-mute`）。
    pub(in crate::view) mute: Color,
    /// 侧栏弱化文字（`--f-dim`）。
    pub(in crate::view) dim: Color,
    /// 命令框与分段轨道（`--f-field`）。
    pub(in crate::view) field: Color,
    /// 命令框悬停（`--wash2` / 柔和提亮）。
    pub(in crate::view) field_hover: Color,
    /// 侧栏行悬停（`--f-hover`）。
    pub(in crate::view) hover: Color,
    /// 侧栏选中行 / 分段激活项（`--f-sel`）。
    pub(in crate::view) sel: Color,
    /// 选中项半像素外描边（`--sel-sh`）。
    pub(in crate::view) sel_border: Color,
    /// 展开的任务树柔和底色（`--f-group`）。
    pub(in crate::view) group: Color,
    /// 等你处理文字（`--need`）。
    pub(in crate::view) need: Color,
    /// 等你处理圆点（`--need-dot`）。
    pub(in crate::view) need_dot: Color,
    /// 等你处理柔和衬底（`--need-bg`）。
    pub(in crate::view) need_bg: Color,
    /// 等你处理悬停衬底。
    pub(in crate::view) need_bg_hover: Color,
    /// 卡片内细分隔线（`--line`）。
    pub(in crate::view) line: Color,
    /// 卡片内浅悬停（`--wash`）。
    pub(in crate::view) wash: Color,
    /// 卡片内选中 / 按钮悬停（`--wash2`）。
    pub(in crate::view) wash2: Color,
    /// 圆点、旋转指示器的基准墨色（`--dot`）。
    pub(in crate::view) dot: Color,
    /// 卡片半像素外描边（`--card-sh`）。
    pub(in crate::view) card_border: Color,
    /// 深色模式下卡片顶部内高光（`--card-sh`）。
    pub(in crate::view) card_inner_top: Option<Color>,
    /// 卡片柔和投影（`--card-sh`）。
    pub(in crate::view) card_shadow: Color,
    /// 选中项在浅色模式下的轻微投影（`--sel-sh`）。
    pub(in crate::view) sel_shadow: Option<Color>,
}

impl WorkbenchChrome {
    /// 按当前主题的明暗取对应的令牌。
    pub(in crate::view) fn of(p: &Palette) -> Self {
        let black = Color::hex(0x00_0000);
        let white = Color::hex(0xFF_FFFF);
        if p.dark {
            let need_dot = Color::hex(0xE2_BA6A);
            Self {
                ink: white.alpha(0.94),
                mute: white.alpha(0.72),
                dim: white.alpha(0.54),
                field: black.alpha(0.20),
                field_hover: white.alpha(0.09),
                hover: white.alpha(0.07),
                sel: white.alpha(0.14),
                sel_border: white.alpha(0.12),
                group: white.alpha(0.035),
                need: p.warning,
                need_dot,
                need_bg: need_dot.alpha(0.14),
                need_bg_hover: need_dot.alpha(0.21),
                line: white.alpha(0.065),
                wash: white.alpha(0.05),
                wash2: white.alpha(0.09),
                dot: white,
                card_border: black.alpha(0.48),
                card_inner_top: Some(white.alpha(0.07)),
                card_shadow: black.alpha(0.42),
                sel_shadow: None,
            }
        } else {
            let ink_line = Color::hex(0x14_1822);
            let need_dot = Color::hex(0xD9_8A00);
            Self {
                ink: black.alpha(0.88),
                mute: black.alpha(0.64),
                dim: black.alpha(0.52),
                field: black.alpha(0.055),
                field_hover: black.alpha(0.08),
                hover: white.alpha(0.38),
                sel: white.alpha(0.74),
                sel_border: black.alpha(0.07),
                group: black.alpha(0.026),
                need: p.warning,
                need_dot,
                need_bg: need_dot.alpha(0.13),
                need_bg_hover: need_dot.alpha(0.20),
                line: ink_line.alpha(0.075),
                wash: ink_line.alpha(0.045),
                wash2: ink_line.alpha(0.08),
                dot: black,
                card_border: black.alpha(0.09),
                card_inner_top: None,
                card_shadow: Color::hex(0x14_1032).alpha(0.11),
                sel_shadow: Some(black.alpha(0.05)),
            }
        }
    }
}

/// 用工作区底色铺满整个窗口，画主卡片投影，再铺上主卡片的底色。没有启用工作台或有壁纸时什么也不做。
pub(in crate::view) fn draw_backdrop(app: &App, frame: &mut Frame<'_>, cards: [Rect; 2]) {
    let Some(tint) = app.window_tint() else {
        return;
    };
    let chrome = WorkbenchChrome::of(&app.palette);
    let window = app.layout.window;
    let stops = tint.stops().map(|(color, at)| ColorStop::new(color, at));
    frame.fill_gradient(window, 0.0, GradientShape::Linear(180.0), &stops, window);
    let main_card = app.workbench_card();
    if main_card.w > 0.0 && main_card.h > 0.0 {
        let covered = frame.covered(main_card, CARD_RADIUS);
        frame.shadow(
            main_card,
            CARD_RADIUS,
            12.0,
            4.0,
            chrome.card_shadow,
            Some(covered),
        );
        frame.surface(main_card, app.palette.editor_bg);
    }
    for card in cards {
        if card.w > 0.0 && card.h > 0.0 {
            frame.surface(card, app.palette.editor_bg);
        }
    }
}

/// 返回窗口纵坐标 `y` 处的渐变底色；没有渐变底色时退回 `palette.sidebar_bg`。
pub(in crate::view) fn tint_at(app: &App, y: f32) -> Color {
    let Some(tint) = app.window_tint() else {
        return app.palette.sidebar_bg;
    };
    let window = app.layout.window;
    let share = ((y - window.y) / window.h.max(1.0)).clamp(0.0, 1.0);
    tint.at(share)
}

/// 用窗口渐变底色在 `rect` 处重新铺底（用于固定表头、底部大纲等需要遮住滚动内容的区域）。
pub(in crate::view) fn fill_tinted_band(
    app: &App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
) {
    let Some(tint) = app.window_tint() else {
        frame.surface_clipped(rect, 0.0, app.palette.sidebar_bg, clip);
        return;
    };
    let window = app.layout.window;
    let stops = tint.stops().map(|(color, at)| ColorStop::new(color, at));
    frame.within(rect.intersect(clip), |frame| {
        frame.fill_gradient(window, 0.0, GradientShape::Linear(180.0), &stops, rect);
    });
}

/// 修整卡片 `rect` 的四角：上下两端的底色不同，各用渐变上对应的颜色。
pub(in crate::view) fn round_card(app: &App, frame: &mut Frame<'_>, rect: Rect, tint: &Tint) {
    let window = app.layout.window;
    let share = |y: f32| ((y - window.y) / window.h.max(1.0)).clamp(0.0, 1.0);
    let [tl, tr, br, bl] = app.island_corners(rect);
    frame.round_surface_corners(rect, [tl, tr, 0.0, 0.0], tint.at(share(rect.y)));
    frame.round_surface_corners(rect, [0.0, 0.0, br, bl], tint.at(share(rect.bottom())));
}

/// 绘制主卡片的半像素外描边，以及深色模式下的顶部内高光。应在修整圆角之后调用。
pub(in crate::view) fn draw_card_border(app: &App, frame: &mut Frame<'_>) {
    if !app.workbench_shown() {
        return;
    }
    let card = app.workbench_card();
    if card.w <= 2.0 || card.h <= 2.0 {
        return;
    }
    let chrome = WorkbenchChrome::of(&app.palette);
    let radius = app.island_corners(card)[0];
    frame.stroke_rounded(
        card.inset(0.25, 0.25),
        (radius - 0.25).max(0.0),
        StrokeStyle::new(0.5),
        chrome.card_border,
        app.layout.window,
    );
    if let Some(top_hl) = chrome.card_inner_top {
        let line = Rect::new(
            card.x + radius,
            card.y + 0.5,
            (card.w - 2.0 * radius).max(0.0),
            1.0,
        );
        frame.rect_clipped(line, 0.0, top_hl, app.layout.window);
    }
}

/// 登记一个可点击的区域，返回鼠标是否在上面。
fn button(app: &mut App, rect: Rect, target: AgentTarget) -> bool {
    let hovered = app.pointer.hover == Hover::Agent(target.key());
    app.hits.agents.push((rect, target));
    hovered
}

/// 绘制侧栏外壳。
pub(in crate::view) fn draw_shell(app: &mut App, frame: &mut Frame<'_>) {
    draw_header(app, frame);
    draw_command(app, frame);
    if app.sidebar_on_page() {
        draw_back(app, frame);
    } else {
        draw_segment(app, frame);
    }
    draw_footer(app, frame);
}

/// 头部：窗口按钮右侧的工作区名，右端是「N 个等你处理」胶囊。
fn draw_header(app: &mut App, frame: &mut Frame<'_>) {
    let header = app.layout.shell.header;
    let row = Rect::new(
        header.x,
        header.y + winc_layout::agents::shell::WORKBENCH_GAP,
        header.w,
        (header.h - winc_layout::agents::shell::WORKBENCH_GAP).max(0.0),
    );
    let chrome = WorkbenchChrome::of(&app.palette);
    let font = Font::ui(app.fonts.ui);
    let left = (app.left_end() + 10.0).max(header.x + 18.0);
    let mut right = header.right() - winc_layout::agents::shell::SIDE_PAD;

    let waiting = app.agents_waiting_count();
    if waiting > 0 {
        let full_label = t!("agents-status-waiting", count = waiting);
        let small_font = Font::ui(app.fonts.ui_small);
        let full_w = frame.measure(small_font, &full_label) + 18.0;
        let label = if left + 60.0 + full_w <= right {
            full_label
        } else {
            waiting.to_string()
        };
        let w = frame.measure(small_font, &label) + 18.0;
        let pill = Rect::new(right - w, row.y + (row.h - 24.0) / 2.0, w, 24.0);
        let hovered = button(app, pill, AgentTarget::WaitingList);
        let fill = if hovered {
            chrome.need_bg_hover
        } else {
            chrome.need_bg
        };
        frame.rect_clipped(pill, 12.0, fill, header);
        crate::view::ui_text_small(frame, app, pill.x + 9.0, pill, &label, chrome.need, header);
        right = pill.x - 6.0;
    }

    let room = (right - left - 12.0).max(0.0);
    if room > 18.0 {
        let title = truncate_text(frame, font, &app.agent_scope_title(), room);
        let w = frame.measure(font, &title);
        let name = Rect::new(left - 6.0, row.y + (row.h - 26.0) / 2.0, w + 12.0, 26.0);
        if button(app, name, AgentTarget::MoreSpaces) {
            frame.rect_clipped(name, 7.0, chrome.hover, header);
        }
        crate::view::ui_text(frame, app, left, row, &title, chrome.ink, header);
    }
}

/// 命令框：点击后打开命令面板。
fn draw_command(app: &mut App, frame: &mut Frame<'_>) {
    let rect = app.layout.shell.command;
    let chrome = WorkbenchChrome::of(&app.palette);
    let hovered = button(app, rect, AgentTarget::Command);
    let fill = if hovered {
        chrome.field_hover
    } else {
        chrome.field
    };
    frame.rect_clipped(rect, RADIUS, fill, rect);
    let cy = rect.y + rect.h / 2.0;
    icons::magnifier(frame, (rect.x + 16.0, cy), chrome.dim, rect);
    let key = winc_keymap::shortcut(winc_keymap::Action::QuickOpen).unwrap_or_default();
    let key_w = frame.measure(Font::ui(app.fonts.ui_small), &key);
    let key_x = rect.right() - 10.0 - key_w;
    let room = (key_x - 8.0 - (rect.x + 30.0)).max(0.0);
    let hint = truncate_text(frame, Font::ui(app.fonts.ui), t!("agents-command-hint"), room);
    crate::view::ui_text(frame, app, rect.x + 30.0, rect, &hint, chrome.dim, rect);
    crate::view::ui_text_small(frame, app, key_x, rect, &key, chrome.dim, rect);
}

/// `Agent / 文件` 分段控件。
fn draw_segment(app: &mut App, frame: &mut Frame<'_>) {
    let rect = app.layout.shell.segment;
    let chrome = WorkbenchChrome::of(&app.palette);
    frame.rect_clipped(rect, RADIUS, chrome.field, rect);
    let half = rect.w / 2.0;
    let count = app.agents_live_count();
    let parts = [
        (
            SidebarView::Agents,
            t!("agents-sidebar-title"),
            (count > 0).then(|| count.to_string()),
        ),
        (SidebarView::Files, t!("agents-sidebar-files"), None),
    ];
    let font = Font::ui(app.fonts.ui);
    let small_font = Font::ui(app.fonts.ui_small);
    for (i, (view, label, badge)) in parts.into_iter().enumerate() {
        let part = Rect::new(rect.x + i as f32 * half, rect.y, half, rect.h);
        let on = app.panels.sidebar.view == view;
        let hovered = button(app, part, AgentTarget::ShowList(view));
        if on {
            let raised = part.inset(2.0, 2.0);
            if let Some(shadow) = chrome.sel_shadow {
                let covered = frame.covered(raised, 7.0);
                frame.shadow(raised, 7.0, 4.0, 1.0, shadow, Some(covered));
            }
            frame.rect_clipped(raised, 7.0, chrome.sel, rect);
            frame.stroke_rounded(
                raised.inset(0.25, 0.25),
                6.75,
                StrokeStyle::new(0.5),
                chrome.sel_border,
                rect,
            );
        }
        let color = if on || hovered {
            chrome.ink
        } else {
            chrome.mute
        };
        let label_w = frame.measure(font, label);
        let badge_w = badge
            .as_deref()
            .map_or(0.0, |b| 6.0 + frame.measure(small_font, b));
        let x = part.x + (part.w - (label_w + badge_w)) / 2.0;
        let end = crate::view::ui_text(frame, app, x, part, label, color, part);
        if let Some(b) = badge {
            crate::view::ui_text_small(frame, app, end + 6.0, part, &b, chrome.dim, part);
        }
    }
}

/// 临时页面上方的「返回」。
fn draw_back(app: &mut App, frame: &mut Frame<'_>) {
    let rect = app.layout.shell.segment;
    let chrome = WorkbenchChrome::of(&app.palette);
    let hovered = button(app, rect, AgentTarget::BackToList);
    if hovered {
        frame.rect_clipped(rect, RADIUS, chrome.hover, rect);
    }
    let color = if hovered { chrome.ink } else { chrome.mute };
    let cy = rect.y + rect.h / 2.0;
    icons::chevron(frame, (rect.x + 12.0, cy), 7.0, Direction::Left, color, rect);
    let label = t!("agents-back-to-list");
    crate::view::ui_text(frame, app, rect.x + 24.0, rect, label, color, rect);
}

/// 底栏：设置、工作区圆点、添加。
fn draw_footer(app: &mut App, frame: &mut Frame<'_>) {
    let footer = app.layout.shell.footer;
    if footer.h <= 0.0 {
        return;
    }
    let chrome = WorkbenchChrome::of(&app.palette);
    let spaces = app.agent_spaces();
    let parts = footer_parts(footer, spaces.len());

    let hovered = button(app, parts.settings, AgentTarget::Settings);
    if hovered {
        frame.rect_clipped(parts.settings, ICON_RADIUS, chrome.field_hover, footer);
    }
    let color = if hovered { chrome.ink } else { chrome.dim };
    icons::gear(frame, crate::view::center(parts.settings), color, footer);

    for (space, slot) in spaces.iter().zip(&parts.dots) {
        let hovered = button(app, *slot, space.target());
        let color = if space.needs_user() {
            chrome.need_dot
        } else if space.current {
            chrome.dot.alpha(0.80)
        } else if hovered {
            chrome.dot.alpha(0.45)
        } else {
            chrome.dot.alpha(0.20)
        };
        let (cx, cy) = crate::view::center(*slot);
        let d = 6.0;
        let dot = Rect::new(cx - d / 2.0, cy - d / 2.0, d, d);
        if space.kind == SpaceKind::All {
            frame.stroke_rounded(
                dot,
                d / 2.0,
                StrokeStyle::new(1.25),
                color,
                footer,
            );
        } else {
            frame.rect_clipped(dot, d / 2.0, color, footer);
        }
        // 现在的工作区有事等处理时，圆点外加一圈淡环表示当前停在这里。
        if space.current && space.needs_user() {
            frame.stroke_rounded(
                dot.inset(-2.0, -2.0),
                5.0,
                StrokeStyle::new(1.25),
                chrome.dot.alpha(0.18),
                footer,
            );
        }
    }
    if let Some(more) = parts.more {
        let hidden = spaces.get(parts.dots.len()..).unwrap_or_default();
        let hovered = button(app, more, AgentTarget::MoreSpaces);
        let color = if hidden.iter().any(|s| s.needs_user()) {
            chrome.need_dot
        } else if hovered || hidden.iter().any(|s| s.current) {
            chrome.ink
        } else {
            chrome.dim
        };
        icons::more(frame, crate::view::center(more), color, footer);
    }

    let hovered = button(app, parts.add, AgentTarget::OpenFolder);
    if hovered {
        frame.rect_clipped(parts.add, ICON_RADIUS, chrome.field_hover, footer);
    }
    let color = if hovered { chrome.ink } else { chrome.dim };
    icons::plus(frame, crate::view::center(parts.add), 10.5, color, footer);
}
