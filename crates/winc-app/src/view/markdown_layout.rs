//! 解析好的 [`Markdown`] 的内联排版与绘制，供插件详情和会话的聊天视图使用。
//!
//! 折行和表格列宽只在文档、可用宽度或字号变化时测量一次，结果由调用方缓存；滚动、悬停和过渡
//! 时按可见范围直接绘制。

use std::ops::Range;

use cpui_render::{Color, Font, FontWeight, Frame, Rect};
use unicode_segmentation::UnicodeSegmentation;
use winc_core::wrap::{no_line_end, no_line_start};
use winc_i18n::t;
use winc_preview::markdown::{Alert, Align, Block, IMAGE_MARK, Inline, Markdown, Style};
use winc_syntax::TokenKind;

use super::ui_baseline;
use crate::app::App;
use crate::field::class_of;
use crate::icons;
use winc_theme::*;

/// 行内代码底色左右多出的宽度（紧凑 / 聊天）。
const CODE_PAD_COMPACT: f32 = 4.0;
const CODE_PAD_CHAT: f32 = 5.0;
/// 聊天视图中行内代码与相邻非空白字符之间的外留白。
const CODE_OUTER_GAP: f32 = 1.5;
/// 聊天视图中代码块标题行的高度。
pub(crate) const CODE_HEADER: f32 = 34.0;
/// 超过这个字节数的代码块不着色。
const HIGHLIGHT_LIMIT: usize = 64 * 1024;

/// 排版的疏密和装饰。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Look {
    /// 插件详情。
    Compact,
    /// 聊天视图：行距大一些，代码块带语言名和复制按钮，表格按内容收紧。
    Chat,
}

impl Look {
    /// 正文行高，按字号等比缩放并取整到整像素。
    pub(crate) fn line(self, size: f32) -> f32 {
        match self {
            Self::Compact => (size * 1.54).round().max(16.0),
            Self::Chat => (size * 1.68).round().max(18.0),
        }
    }
}

/// 一次命中测试的结果：字节偏移与所属视觉行编号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MdHit {
    pub(crate) byte: usize,
    pub(crate) line_id: usize,
}

/// 一段可命中、可选择文字的几何与字节映射。
#[derive(Debug, Clone)]
struct MdHitRun {
    /// 相对布局左上角的矩形。
    rect: Rect,
    /// 在 [`MdTextMap::plain`] 中的 UTF-8 字节范围。
    bytes: Range<usize>,
    /// 在 [`MdTextMap::x_stops`] 中的下标范围。
    stops: Range<usize>,
    /// 同一视觉行内的 run 共享同一个编号，用于合并选区矩形与三击选行。
    line_id: usize,
}

/// 排版后的纯文本与字符级命中测试表，排版时一次构建，交互期零重测。
#[derive(Debug, Clone, Default)]
pub(crate) struct MdTextMap {
    /// 按阅读顺序拼接的纯文本。
    pub(crate) plain: String,
    runs: Vec<MdHitRun>,
    /// 每个字符边界的 `(plain 中的 UTF-8 字节偏移, 相对布局左沿的 x)`。
    x_stops: Vec<(usize, f32)>,
    next_line_id: usize,
}

impl MdTextMap {
    fn begin_line(&mut self) -> usize {
        let id = self.next_line_id;
        self.next_line_id += 1;
        id
    }

    fn push_run_with_advances(
        &mut self,
        rect: Rect,
        line_id: usize,
        text: &str,
        advances: &[f32],
    ) {
        if text.is_empty() {
            return;
        }
        let start = self.plain.len();
        self.plain.push_str(text);
        let end = self.plain.len();

        let stop_start = self.x_stops.len();
        self.x_stops.reserve(advances.len() + 1);
        let mut x = rect.x;
        self.x_stops.push((start, x));
        for (k, (i, c)) in text.char_indices().enumerate() {
            let adv = advances.get(k).copied().unwrap_or(0.0);
            x += adv;
            self.x_stops.push((start + i + c.len_utf8(), x));
        }
        let stop_end = self.x_stops.len();
        self.runs.push(MdHitRun {
            rect,
            bytes: start..end,
            stops: stop_start..stop_end,
            line_id,
        });
    }

    fn push_mono_ascii_run(&mut self, rect: Rect, line_id: usize, text: &str, cell: f32) {
        if text.is_empty() {
            return;
        }
        let start = self.plain.len();
        self.plain.push_str(text);
        let end = self.plain.len();

        let stop_start = self.x_stops.len();
        self.x_stops.reserve(text.len() + 1);
        let mut x = rect.x;
        self.x_stops.push((start, x));
        for i in 0..text.len() {
            x += cell;
            self.x_stops.push((start + i + 1, x));
        }
        let stop_end = self.x_stops.len();
        self.runs.push(MdHitRun {
            rect,
            bytes: start..end,
            stops: stop_start..stop_end,
            line_id,
        });
    }

    /// 判断局部坐标 `(lx, ly)` 是否落在任意可命中文字矩形内。
    fn point_over_text(&self, lx: f32, ly: f32) -> bool {
        self.runs.iter().any(|run| run.rect.contains(lx, ly))
    }

    /// 返回局部坐标 `(lx, ly)` 最近的 UTF-8 字节偏移与所属视觉行编号。
    fn hit_test_with_line(&self, lx: f32, ly: f32) -> Option<MdHit> {
        if self.runs.is_empty() {
            return None;
        }
        // 同一表格行的各单元格独立排版，不能用第一列的 line_id 过滤其他列。
        let run = self
            .runs
            .iter()
            .find(|r| r.rect.contains(lx, ly))
            .or_else(|| {
                let distance = |r: &MdHitRun| {
                    let dx = horizontal_distance(lx, r.rect);
                    let dy = vertical_distance(ly, r.rect);
                    dx * dx + dy * dy
                };
                self.runs
                    .iter()
                    .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            })?;
        let stops = &self.x_stops[run.stops.clone()];
        let j = stops.partition_point(|&(_, sx)| sx < lx);
        let mut k = match (j.checked_sub(1), stops.get(j)) {
            (Some(l), Some(r)) if lx - stops[l].1 <= r.1 - lx => l,
            (_, Some(_)) => j,
            (Some(l), None) => l,
            (None, None) => {
                return Some(MdHit {
                    byte: run.bytes.start,
                    line_id: run.line_id,
                });
            }
        };
        // 组合字符/ZWJ emoji 的后续码点步进为 0，向右对齐时越过等 x 停靠点，避免落在字素簇内部。
        let sx = stops[k].1;
        while k > 0 && k + 1 < stops.len() && (stops[k + 1].1 - sx).abs() <= f32::EPSILON {
            k += 1;
        }
        Some(MdHit {
            byte: stops[k].0,
            line_id: run.line_id,
        })
    }

    /// 返回局部坐标 `(lx, ly)` 最近的 UTF-8 字节偏移。
    #[cfg(test)]
    fn hit_test(&self, lx: f32, ly: f32) -> Option<usize> {
        self.hit_test_with_line(lx, ly).map(|h| h.byte)
    }

    fn x_of(&self, run: &MdHitRun, byte: usize) -> f32 {
        let stops = &self.x_stops[run.stops.clone()];
        let i = stops.partition_point(|&(at, _)| at < byte);
        stops
            .get(i)
            .or(stops.last())
            .map_or(run.rect.x, |&(_, x)| x)
    }

    /// 返回包含 `byte` 的词的字节范围。
    fn word_range(&self, byte: usize) -> Range<usize> {
        let text = &self.plain;
        let byte = clamp_char_boundary(text, byte);
        let Some(g) = text[byte..]
            .graphemes(true)
            .next()
            .or_else(|| text[..byte].graphemes(true).next_back())
        else {
            return byte..byte;
        };
        let at = if byte < text.len() {
            byte
        } else {
            byte - g.len()
        };
        let class = class_of(g);
        let start = text[..at]
            .grapheme_indices(true)
            .rev()
            .take_while(|&(_, g)| class_of(g) == class)
            .last()
            .map_or(at, |(i, _)| i);
        let end = text[at..]
            .grapheme_indices(true)
            .find(|&(_, g)| class_of(g) != class)
            .map_or(text.len(), |(i, _)| at + i);
        start..end
    }

    /// 返回指定视觉行编号覆盖的全部字节范围。
    fn line_range_by_id(&self, line_id: usize) -> Option<Range<usize>> {
        let mut start = usize::MAX;
        let mut end = 0;
        for r in self.runs.iter().filter(|r| r.line_id == line_id) {
            start = start.min(r.bytes.start);
            end = end.max(r.bytes.end);
        }
        (start != usize::MAX).then_some(start..end)
    }

    /// 返回包含 `byte` 的视觉行所覆盖的全部字节范围。
    fn line_range(&self, byte: usize) -> Range<usize> {
        let byte = clamp_char_boundary(&self.plain, byte);
        // 优先半开区间 `[start, end)`，避免折行首字节恰好等于上一行 `end` 时误选上一行。
        let run = self
            .runs
            .iter()
            .find(|r| r.bytes.start <= byte && byte < r.bytes.end)
            .or_else(|| {
                self.runs
                    .iter()
                    .find(|r| r.bytes.start <= byte && byte <= r.bytes.end)
            });
        let Some(run) = run else {
            return byte..byte;
        };
        self.line_range_by_id(run.line_id).unwrap_or(byte..byte)
    }

    /// 计算 `range` 对应的选区矩形列表（布局局部坐标），同一视觉行内相邻矩形已合并。
    fn selection_rects(&self, range: Range<usize>) -> Vec<Rect> {
        if range.start >= range.end {
            return Vec::new();
        }
        let mut out: Vec<(usize, Rect)> = Vec::new();
        for run in &self.runs {
            let start = range.start.max(run.bytes.start);
            let end = range.end.min(run.bytes.end);
            if start >= end {
                continue;
            }
            let x0 = self.x_of(run, start);
            let x1 = self.x_of(run, end);
            let w = (x1 - x0).max(1.0);
            let rect = Rect::new(x0, run.rect.y, w, run.rect.h);
            if let Some((last_line, last_rect)) = out.last_mut()
                && *last_line == run.line_id
                && (rect.x - last_rect.right()).abs() <= 16.0
            {
                let top = last_rect.y.min(rect.y);
                let bottom = last_rect.bottom().max(rect.bottom());
                let left = last_rect.x.min(rect.x);
                let right = last_rect.right().max(rect.right());
                *last_rect = Rect::new(left, top, right - left, bottom - top);
            } else {
                out.push((run.line_id, rect));
            }
        }
        out.into_iter().map(|(_, rect)| rect).collect()
    }

    /// 返回 `range` 第一个相交 run 的顶部纵坐标。
    fn range_top(&self, range: Range<usize>) -> Option<f32> {
        if range.start >= range.end {
            return None;
        }
        self.runs
            .iter()
            .find(|r| r.bytes.start < range.end && r.bytes.end > range.start)
            .map(|r| r.rect.y)
    }
}

fn vertical_distance(y: f32, rect: Rect) -> f32 {
    if y < rect.y {
        rect.y - y
    } else if y > rect.bottom() {
        y - rect.bottom()
    } else {
        0.0
    }
}

fn horizontal_distance(x: f32, rect: Rect) -> f32 {
    if x < rect.x {
        rect.x - x
    } else if x > rect.right() {
        x - rect.right()
    } else {
        0.0
    }
}

fn clamp_char_boundary(text: &str, byte: usize) -> usize {
    let mut b = byte.min(text.len());
    while b > 0 && !text.is_char_boundary(b) {
        b -= 1;
    }
    b
}

/// 一份文档排好的版：文字、底色和线条的位置，相对左上角。
#[derive(Debug)]
pub(crate) struct CachedMdLayout {
    /// 文档的地址，调用方据此判断是不是同一份。
    pub(crate) doc_key: usize,
    room: u32,
    font_bits: u32,
    /// 排版总高度（逻辑像素）。
    pub(crate) height: f32,
    /// 最宽一行文字的宽度，仅 [`layout_plain`] 给出，其他为可用宽度。
    pub(crate) width: f32,
    /// 带标题行的代码块：标题行的位置和代码原文。
    pub(crate) codes: Vec<(Rect, String)>,
    /// 行内链接的命中矩形与目标地址（相对布局左上角）。
    pub(crate) links: Vec<(Rect, String)>,
    /// 供下划线项引用的去重链接地址列表。
    link_urls: Vec<String>,
    /// 是否按聊天视图样式绘制（影响链接默认淡下划线等细节）。
    chat: bool,
    items: Vec<MdItem>,
    /// 字符级命中测试表与按阅读顺序拼接的纯文本。
    pub(crate) text_map: MdTextMap,
}

#[derive(Debug, Clone, Copy)]
enum MdTone {
    Primary,
    Muted,
    Subtle,
    Link,
    Alert(Alert),
    Token(TokenKind),
}

#[derive(Debug, Clone, Copy)]
enum MdFill {
    GroupBg,
    CodeHeader,
    CodeGutterLine,
    InlineCode,
    QuoteBg,
    QuoteBar,
    NestedQuoteBg,
    NestedQuoteBar,
    AlertBg(Alert),
    AlertBar(Alert),
    TableHead,
    TableStripe,
    TableColLine,
    ListGuide,
    Mark,
    Separator,
    ChromeLine,
    AccentBar,
}

#[derive(Debug, Clone, Copy)]
enum MdBorder {
    ChromeLine,
}

#[derive(Debug)]
enum MdItem {
    Text {
        rect: Rect,
        font: Font,
        /// 基线按这个字号的界面文字对齐；`None` 时按等宽字体在行内居中。
        baseline: Option<f32>,
        tone: MdTone,
        text: String,
    },
    Rect {
        rect: Rect,
        radius: [f32; 4],
        fill: MdFill,
    },
    Border(Rect, f32, MdBorder),
    AlertIcon {
        center: (f32, f32),
        alert: Alert,
    },
    DetailsChevron {
        center: (f32, f32),
    },
    Checkbox {
        rect: Rect,
        checked: bool,
    },
    Strike(Rect),
    Underline {
        rect: Rect,
        baseline: f32,
        link_url: Option<usize>,
    },
}

fn alert_color(dark: bool, alert: Alert) -> Color {
    let (light, night) = match alert {
        Alert::Note => (0x0969da, 0x4493f8),
        Alert::Tip => (0x1a7f37, 0x3fb950),
        Alert::Important => (0x8250df, 0xab7df8),
        Alert::Warning => (0x8a5a00, 0xd29922),
        Alert::Caution => (0xd1242f, 0xf85149),
    };
    Color::hex(if dark { night } else { light })
}

fn blend_over(fg: Color, bg: Color) -> Color {
    let a = fg.a;
    Color {
        r: bg.r + (fg.r - bg.r) * a,
        g: bg.g + (fg.g - bg.g) * a,
        b: bg.b + (fg.b - bg.b) * a,
        a: 1.0,
    }
}

/// 保证链接色在编辑器底色与行内代码底色上都达到 WCAG AA 4.5:1。
///
/// 优先原样返回主题的 `accent`，仅在对比度不足时朝黑/白方向最小幅调整明度以保留色相。
fn link_color(p: &Palette) -> Color {
    let inline_bg = blend_over(p.text.alpha(if p.dark { 0.09 } else { 0.055 }), p.editor_bg);
    let c = readable(p.accent, p.editor_bg, 4.5);
    readable(c, inline_bg, 4.5)
}

fn alert_title(alert: Alert) -> &'static str {
    match alert {
        Alert::Note => t!("menu-md-block-callout-note"),
        Alert::Tip => t!("menu-md-block-callout-tip"),
        Alert::Important => t!("menu-md-block-callout-important"),
        Alert::Warning => t!("menu-md-block-callout-warning"),
        Alert::Caution => t!("menu-md-block-callout-caution"),
    }
}

impl CachedMdLayout {
    /// 是否就是按可用宽度 `room`、字号 `font` 排的。
    pub(crate) fn fits(&self, room: f32, font: f32) -> bool {
        self.room == room_key(room) && self.font_bits == font.to_bits()
    }

    /// 排版后的纯文本（不含代码块语言标题、提示块标题和列表圆点标记）。
    pub(crate) fn plain_text(&self) -> &str {
        &self.text_map.plain
    }

    /// 局部坐标 `(lx, ly)` 处命中的行内链接地址。
    pub(crate) fn link_at(&self, lx: f32, ly: f32) -> Option<&str> {
        self.links
            .iter()
            .rev()
            .find(|(rect, _)| rect.contains(lx, ly))
            .map(|(_, url)| url.as_str())
    }

    /// 局部坐标 `(lx, ly)` 最近的 UTF-8 字节偏移与所属视觉行编号。
    pub(crate) fn hit_test_line(&self, lx: f32, ly: f32) -> Option<MdHit> {
        self.text_map.hit_test_with_line(lx, ly)
    }

    /// 局部坐标 `(lx, ly)` 最近的 UTF-8 字节偏移。
    #[cfg(test)]
    pub(crate) fn hit_test(&self, lx: f32, ly: f32) -> Option<usize> {
        self.text_map.hit_test(lx, ly)
    }

    /// 局部坐标 `(lx, ly)` 是否位于任意可选文字上。
    pub(crate) fn point_over_text(&self, lx: f32, ly: f32) -> bool {
        self.text_map.point_over_text(lx, ly)
    }

    /// 包含 `byte` 的词的字节范围。
    pub(crate) fn word_range(&self, byte: usize) -> Range<usize> {
        self.text_map.word_range(byte)
    }

    /// 指定视觉行编号 `line_id` 对应的完整字节范围。
    pub(crate) fn visual_line_range(&self, line_id: usize) -> Option<Range<usize>> {
        self.text_map.line_range_by_id(line_id)
    }

    /// 包含 `byte` 的视觉行的字节范围。
    pub(crate) fn line_range(&self, byte: usize) -> Range<usize> {
        self.text_map.line_range(byte)
    }

    /// 测试辅助：返回所有可命中文字段的 `(line_id, rect, bytes)`。
    #[cfg(test)]
    pub(crate) fn hit_runs_for_test(&self) -> Vec<(usize, Rect, Range<usize>)> {
        self.text_map
            .runs
            .iter()
            .map(|r| (r.line_id, r.rect, r.bytes.clone()))
            .collect()
    }

    /// 字节范围 `range` 对应的选区矩形列表（布局局部坐标）。
    pub(crate) fn selection_rects(&self, range: Range<usize>) -> Vec<Rect> {
        self.text_map.selection_rects(range)
    }

    /// 字节范围 `range` 首行的顶部纵坐标（布局局部坐标）。
    pub(crate) fn range_top(&self, range: Range<usize>) -> Option<f32> {
        self.text_map.range_top(range)
    }
}

fn room_key(room: f32) -> u32 {
    room.round().max(0.0) as u32
}

fn items_bottom(items: &[MdItem]) -> Option<f32> {
    items
        .iter()
        .map(|item| match item {
            MdItem::Text { rect, .. }
            | MdItem::Rect { rect, .. }
            | MdItem::Border(rect, ..)
            | MdItem::Checkbox { rect, .. }
            | MdItem::Strike(rect)
            | MdItem::Underline { rect, .. } => rect.bottom(),
            MdItem::AlertIcon { center, .. } => center.1 + 7.0,
            MdItem::DetailsChevron { center } => center.1 + 6.0,
        })
        .reduce(f32::max)
}

/// 按宽度 `room` 排版文档 `doc`。
pub(crate) fn layout_document(
    app: &App,
    frame: &mut Frame<'_>,
    room: f32,
    doc: &Markdown,
    look: Look,
) -> CachedMdLayout {
    let mut layouter = Layouter {
        app,
        frame,
        look,
        out: Vec::new(),
        codes: Vec::new(),
        links: Vec::new(),
        link_urls: Vec::new(),
        text_map: MdTextMap::default(),
        list_depth: 0,
        quote_depth: 0,
        quote_muted: false,
    };
    let mut height = layouter.blocks(0.0, 0.0, room, &doc.blocks, true);
    let (items, codes, links, link_urls, text_map) = (
        layouter.out,
        layouter.codes,
        layouter.links,
        layouter.link_urls,
        layouter.text_map,
    );
    // 聊天视图自己安排各项的间距，去掉最后一段之后的空白。
    if look == Look::Chat {
        height = items_bottom(&items).unwrap_or(0.0);
    }
    CachedMdLayout {
        doc_key: std::ptr::from_ref(doc) as usize,
        room: room_key(room),
        font_bits: app.fonts.ui.to_bits(),
        height,
        width: room,
        codes,
        links,
        link_urls,
        chat: look == Look::Chat,
        items,
        text_map,
    }
}

/// 按宽度 `room` 排版不解析格式的文字 `text`，保留其中的换行。
pub(crate) fn layout_plain(
    app: &App,
    frame: &mut Frame<'_>,
    room: f32,
    text: &str,
) -> CachedMdLayout {
    let size = app.fonts.ui;
    let font = Font::ui(size);
    let line_h = Look::Chat.line(size);
    let mut items = Vec::new();
    let mut text_map = MdTextMap::default();
    let (mut y, mut width) = (0.0, 0.0_f32);
    let mut first = true;
    for raw_line in text.lines() {
        let expanded = raw_line.contains('\t').then(|| raw_line.replace('\t', "    "));
        let line = expanded.as_deref().unwrap_or(raw_line);
        if !first {
            text_map.plain.push('\n');
        }
        first = false;
        let measured = MeasuredLine::plain(frame, font, line);
        let parts = wrap_measured(line, &measured, room);
        let mut consumed = 0;
        for (range, c_range) in parts {
            // 视觉折行略过行首尾空格，但不改变纯文本及其字节偏移。
            text_map.plain.push_str(&line[consumed..range.start]);
            consumed = range.end;
            let part = &line[range];
            let part_w =
                (measured.raw_prefix[c_range.end] - measured.raw_prefix[c_range.start]).max(0.0);
            let adv = &measured.raw_advances[c_range];
            width = width.max(part_w);
            let rect = Rect::new(0.0, y, part_w, line_h);
            let line_id = text_map.begin_line();
            text_map.push_run_with_advances(rect, line_id, part, adv);
            items.push(MdItem::Text {
                rect: Rect::new(0.0, y, room, line_h),
                font,
                baseline: Some(size),
                tone: MdTone::Primary,
                text: part.to_owned(),
            });
            y += line_h;
        }
        text_map.plain.push_str(&line[consumed..]);
    }
    CachedMdLayout {
        doc_key: 0,
        room: room_key(room),
        font_bits: size.to_bits(),
        height: y,
        width: width.ceil().min(room),
        codes: Vec::new(),
        links: Vec::new(),
        link_urls: Vec::new(),
        chat: false,
        items,
        text_map,
    }
}

/// 把排好的版画在 `(x, y)` 处，只画 `clip` 里看得见的部分。
pub(crate) fn draw_layout(
    app: &App,
    frame: &mut Frame<'_>,
    origin: (f32, f32),
    cached: &CachedMdLayout,
    clip: Rect,
) {
    draw_layout_highlighted(app, frame, origin, cached, clip, None, None, None);
}

/// 把排好的版画在 `(x, y)` 处，可选绘制选区底色、引用跳转闪烁高亮和悬停链接下划线。
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_layout_highlighted(
    app: &App,
    frame: &mut Frame<'_>,
    (x, y): (f32, f32),
    cached: &CachedMdLayout,
    clip: Rect,
    selection: Option<Range<usize>>,
    flash: Option<(Range<usize>, f32)>,
    hovered_link: Option<&str>,
) {
    let p = &*app.palette;
    let chrome = super::agents::shell::WorkbenchChrome::of(p);
    let link = link_color(p);
    let at = |r: &Rect| Rect::new(x + r.x, y + r.y, r.w, r.h);
    let hidden = |r: Rect| r.bottom() < clip.y || r.y > clip.bottom();
    for item in &cached.items {
        match item {
            MdItem::Rect { rect, radius, fill } => {
                let rect = at(rect);
                if hidden(rect) {
                    continue;
                }
                let color = match fill {
                    MdFill::GroupBg => p.group_bg,
                    MdFill::CodeHeader => p.text.alpha(if p.dark { 0.04 } else { 0.028 }),
                    MdFill::CodeGutterLine => chrome.line.alpha(0.60),
                    MdFill::InlineCode => p.text.alpha(if p.dark { 0.09 } else { 0.055 }),
                    MdFill::QuoteBg => p.text.alpha(if p.dark { 0.032 } else { 0.025 }),
                    MdFill::QuoteBar => p.text.alpha(if p.dark { 0.30 } else { 0.26 }),
                    MdFill::NestedQuoteBg => p.text.alpha(if p.dark { 0.048 } else { 0.036 }),
                    MdFill::NestedQuoteBar => p.text.alpha(if p.dark { 0.22 } else { 0.18 }),
                    MdFill::AlertBg(alert) => {
                        alert_color(p.dark, *alert).alpha(if p.dark { 0.10 } else { 0.065 })
                    }
                    MdFill::AlertBar(alert) => alert_color(p.dark, *alert),
                    MdFill::TableHead => chrome.wash,
                    MdFill::TableStripe => p.text.alpha(if p.dark { 0.022 } else { 0.016 }),
                    MdFill::TableColLine => chrome.line.alpha(0.55),
                    MdFill::ListGuide => chrome.line.alpha(0.70),
                    MdFill::Mark => p.warning.alpha(if p.dark { 0.26 } else { 0.22 }),
                    MdFill::Separator => p.separator,
                    MdFill::ChromeLine => chrome.line,
                    MdFill::AccentBar => p.accent.alpha(0.45),
                };
                frame.rect_clipped(rect, *radius, color, clip);
            }
            MdItem::Border(rect, radius, kind) => {
                let rect = at(rect);
                if !hidden(rect) {
                    let color = match kind {
                        MdBorder::ChromeLine => chrome.line,
                    };
                    super::agents::draw_rounded_border(frame, rect, *radius, color, clip);
                }
            }
            _ => {}
        }
    }
    if let Some((range, alpha)) = flash
        && alpha > 0.01
    {
        let color = p.accent.alpha(0.28 * alpha.clamp(0.0, 1.0));
        for rect in cached.selection_rects(range) {
            let rect = at(&rect);
            if !hidden(rect) {
                frame.rect_clipped(rect, 2.0, color, clip);
            }
        }
    }
    if let Some(range) = selection {
        for rect in cached.selection_rects(range) {
            let rect = at(&rect);
            if !hidden(rect) {
                frame.rect_clipped(rect, 2.0, p.selection, clip);
            }
        }
    }
    for item in &cached.items {
        match item {
            MdItem::Text {
                rect,
                font,
                baseline,
                tone,
                text,
            } => {
                let rect = at(rect);
                if hidden(rect) {
                    continue;
                }
                let color: Color = match tone {
                    MdTone::Primary => p.text,
                    MdTone::Muted => p.text_muted,
                    MdTone::Subtle => p.text_dim.alpha(0.65),
                    MdTone::Link => link,
                    MdTone::Alert(alert) => alert_color(p.dark, *alert),
                    MdTone::Token(kind) => p.token(*kind),
                };
                let baseline = match baseline {
                    Some(size) => ui_baseline(app, rect, *size),
                    None => rect.y + (rect.h + font.size * 0.72) / 2.0,
                };
                frame.text(*font, (rect.x, baseline), text, color, clip);
            }
            MdItem::AlertIcon { center, alert } => {
                let c = (x + center.0, y + center.1);
                if c.1 + 9.0 < clip.y || c.1 - 9.0 > clip.bottom() {
                    continue;
                }
                let color = alert_color(p.dark, *alert);
                match alert {
                    Alert::Note => icons::info(frame, c, color, clip),
                    Alert::Tip => icons::sparkle(frame, c, color, clip),
                    Alert::Important => icons::bell(frame, c, color, clip),
                    Alert::Warning => icons::warning(frame, c, color, clip),
                    Alert::Caution => icons::error(frame, c, color, clip),
                }
            }
            MdItem::DetailsChevron { center } => {
                let c = (x + center.0, y + center.1);
                if c.1 + 8.0 < clip.y || c.1 - 8.0 > clip.bottom() {
                    continue;
                }
                icons::chevron(frame, c, 9.0, icons::Direction::Down, p.text_muted, clip);
            }
            MdItem::Checkbox { rect, checked } => {
                let rect = at(rect);
                if !hidden(rect) {
                    if *checked {
                        frame.rect_clipped(rect, 3.5, p.accent_fill, clip);
                        icons::check(frame, super::center(rect), 9.5, p.text_on_accent, clip);
                    } else {
                        super::agents::draw_rounded_border(
                            frame,
                            rect,
                            3.5,
                            p.text_muted.alpha(0.65),
                            clip,
                        );
                    }
                }
            }
            MdItem::Strike(rect) => {
                let rect = at(rect);
                if !hidden(rect) {
                    frame.rect_clipped(rect, 0.0, p.text_muted, clip);
                }
            }
            MdItem::Underline {
                rect,
                baseline,
                link_url,
            } => {
                let rect = at(rect);
                if hidden(rect) {
                    continue;
                }
                let color = match link_url {
                    Some(idx) => {
                        let is_hovered = hovered_link
                            .is_some_and(|h| cached.link_urls.get(*idx).is_some_and(|u| u == h));
                        if is_hovered {
                            link
                        } else if cached.chat {
                            link.alpha(0.38)
                        } else {
                            continue;
                        }
                    }
                    None => p.text_muted,
                };
                let ul_y = (ui_baseline(app, rect, *baseline) + 2.5)
                    .round()
                    .min(rect.bottom() - 1.0);
                frame.rect_clipped(Rect::new(rect.x, ul_y, rect.w, 1.0), 0.0, color, clip);
            }
            _ => {}
        }
    }
}

/// 一段行内文字的排法。
#[derive(Clone, Copy)]
struct TextLook {
    size: f32,
    weight: FontWeight,
    tone: MdTone,
    line: f32,
}

/// 整理过的行内文字：去掉图片占位符、合并多余空白，保留硬换行与链接地址。
struct Clean {
    text: String,
    /// 每段的字节范围和样式。
    runs: Vec<(Range<usize>, Style)>,
    links: Vec<String>,
}

impl Clean {
    fn new(inline: &Inline) -> Self {
        let mut clean = Self {
            text: String::new(),
            runs: Vec::new(),
            links: inline.links.clone(),
        };
        let mut start = 0;
        let mut img_idx = 0;
        for run in &inline.runs {
            clean.push_with_images(&inline.text[start..run.end], run.style, &inline.images, &mut img_idx);
            start = run.end;
        }
        clean.push_with_images(&inline.text[start..], Style::default(), &inline.images, &mut img_idx);
        let kept = clean.text.trim_end().len();
        clean.text.truncate(kept);
        for (range, _) in &mut clean.runs {
            range.end = range.end.min(kept);
        }
        clean.runs.retain(|(range, _)| !range.is_empty());
        clean
    }

    fn push_with_images(
        &mut self,
        part: &str,
        style: Style,
        images: &[winc_preview::markdown::Image],
        img_idx: &mut usize,
    ) {
        let from = self.text.len();
        for c in part.chars() {
            if c == IMAGE_MARK {
                let img = images.get(*img_idx);
                *img_idx += 1;
                let alt = img
                    .map(|i| i.alt.trim())
                    .filter(|a| !a.is_empty())
                    .unwrap_or_else(|| t!("agents-chat-image-alt"));
                if !self.text.is_empty()
                    && !self.text.ends_with([' ', '\n'])
                    && self
                        .text
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_ascii_alphanumeric())
                {
                    self.text.push(' ');
                }
                self.text.push('[');
                self.text.push_str(alt);
                self.text.push(']');
            } else if c != '\n' && c.is_whitespace() {
                if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                    self.text.push(' ');
                }
            } else {
                self.text.push(c);
            }
        }
        if self.text.len() > from {
            self.runs.push((from..self.text.len(), style));
        }
    }

    /// 聊天视图中行内代码胶囊与相邻非空白字符之间的外留白。
    fn code_outer_pad(&self, run: &Range<usize>, part: &Range<usize>, chat: bool) -> (f32, f32) {
        if !chat {
            return (0.0, 0.0);
        }
        let left = if part.start == run.start
            && run.start > 0
            && self.text[..run.start]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_whitespace())
        {
            CODE_OUTER_GAP
        } else {
            0.0
        };
        let right = if part.end == run.end
            && run.end < self.text.len()
            && self.text[run.end..]
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace())
        {
            CODE_OUTER_GAP
        } else {
            0.0
        };
        (left, right)
    }

    /// `range` 的宽度，行内代码的两端各多出对应内边距与外留白（供测量单行或测试使用）。
    #[cfg(test)]
    #[allow(dead_code)]
    fn width(&self, frame: &mut Frame<'_>, look: TextLook, chat: bool, range: Range<usize>) -> f32 {
        let pad = if chat { CODE_PAD_CHAT } else { CODE_PAD_COMPACT };
        let first = self.runs.partition_point(|(run, _)| run.end <= range.start);
        (self.runs[first..].iter())
            .take_while(|(run, _)| run.start < range.end)
            .map(|(run, style)| {
                let part = run.start.max(range.start)..run.end.min(range.end);
                let mut w = frame.measure(run_font(look, *style, chat), &self.text[part.clone()]);
                if style.has(Style::CODE) {
                    let (left_gap, right_gap) = self.code_outer_pad(run, &part, chat);
                    w += left_gap + right_gap;
                    w += pad * f32::from(u8::from(part.start == run.start));
                    w += pad * f32::from(u8::from(part.end == run.end));
                }
                w
            })
            .sum()
    }
}

/// 行内代码重叠区相对于某个 `\n` 分段的附加边距元数据，用于在窄单元格中零重测调整内边距。
#[derive(Clone, Copy)]
struct CodeWrapSpan {
    c_start: usize,
    c_end: usize,
    left_gap: f32,
    right_gap: f32,
    pad_left: bool,
    pad_right: bool,
}

/// 一条不含 `\n` 的逻辑行的预测量数据：一次 `advances_in` 调用同时服务折行、绘制与选区命中。
struct MeasuredLine {
    /// 纯 ASCII 时留空以 O(1) 字节即字符索引；非 ASCII 时存各字符相对行首的字节偏移。
    char_bytes: Vec<usize>,
    /// 每个字符的原始步进宽度（不含行内代码胶囊内边距与外留白）。
    raw_advances: Vec<f32>,
    /// `raw_advances` 的前缀和，长度为 `char_count + 1`。
    raw_prefix: Vec<f32>,
    /// 若行内含 `Style::CODE`，保存包含胶囊内边距与外留白的前缀和。
    wrap_prefix: Option<Vec<f32>>,
    /// 若行内含 `Style::CODE`，记录各代码段元数据以便窄单元格重算 `wrap_prefix`。
    code_spans: Vec<CodeWrapSpan>,
}

impl MeasuredLine {
    fn plain(frame: &mut Frame<'_>, font: Font, text: &str) -> Self {
        let char_bytes = if text.is_ascii() {
            Vec::new()
        } else {
            text.char_indices().map(|(i, _)| i).collect()
        };
        let char_count = if char_bytes.is_empty() {
            text.len()
        } else {
            char_bytes.len()
        };
        let mut raw_advances = if text.is_empty() {
            Vec::new()
        } else {
            frame.advances_in(font, text, 0..text.len())
        };
        normalize_advances(&mut raw_advances, char_count);
        let raw_prefix = build_prefix(&raw_advances);
        Self {
            char_bytes,
            raw_advances,
            raw_prefix,
            wrap_prefix: None,
            code_spans: Vec::new(),
        }
    }

    fn clean(
        frame: &mut Frame<'_>,
        clean: &Clean,
        part_abs: Range<usize>,
        runs: &[(Range<usize>, Style)],
        look: TextLook,
        chat: bool,
        code_pad: f32,
    ) -> Self {
        let part_text = &clean.text[part_abs.clone()];
        let char_bytes = if part_text.is_ascii() {
            Vec::new()
        } else {
            part_text.char_indices().map(|(i, _)| i).collect()
        };
        let char_count = if char_bytes.is_empty() {
            part_text.len()
        } else {
            char_bytes.len()
        };
        let mut raw_advances = Vec::with_capacity(char_count);
        let mut code_spans = Vec::new();
        let mut cursor = part_abs.start;
        for (run, style) in runs {
            let overlap = run.start.max(part_abs.start)..run.end.min(part_abs.end);
            if overlap.is_empty() {
                continue;
            }
            if overlap.start > cursor {
                let gap_chars = clean.text[cursor..overlap.start].chars().count();
                raw_advances.extend(std::iter::repeat_n(0.0, gap_chars));
            }
            let c_start = raw_advances.len();
            let font = run_font(look, *style, chat);
            let mut adv = frame.advances_in(font, &clean.text, overlap.clone());
            let count = clean.text[overlap.clone()].chars().count();
            normalize_advances(&mut adv, count);
            raw_advances.extend(adv);
            let c_end = raw_advances.len();
            if style.has(Style::CODE) && c_end > c_start {
                let (left_gap, right_gap) = clean.code_outer_pad(run, &overlap, chat);
                code_spans.push(CodeWrapSpan {
                    c_start,
                    c_end,
                    left_gap,
                    right_gap,
                    pad_left: overlap.start == run.start,
                    pad_right: overlap.end == run.end,
                });
            }
            cursor = overlap.end;
        }
        if cursor < part_abs.end {
            let gap_chars = clean.text[cursor..part_abs.end].chars().count();
            raw_advances.extend(std::iter::repeat_n(0.0, gap_chars));
        }
        normalize_advances(&mut raw_advances, char_count);
        let raw_prefix = build_prefix(&raw_advances);
        let wrap_prefix = build_wrap_prefix(&raw_advances, &code_spans, code_pad);
        Self {
            char_bytes,
            raw_advances,
            raw_prefix,
            wrap_prefix,
            code_spans,
        }
    }

    fn has_code(&self) -> bool {
        !self.code_spans.is_empty()
    }

    fn recompute_wrap_prefix(&mut self, code_pad: f32) {
        self.wrap_prefix = build_wrap_prefix(&self.raw_advances, &self.code_spans, code_pad);
    }

    fn char_idx(&self, byte: usize) -> usize {
        if self.char_bytes.is_empty() {
            byte.min(self.raw_advances.len())
        } else {
            self.char_bytes.partition_point(|&b| b < byte)
        }
    }

    fn char_byte_at(&self, text_len: usize, ci: usize) -> usize {
        if self.char_bytes.is_empty() {
            ci.min(text_len)
        } else {
            self.char_bytes.get(ci).copied().unwrap_or(text_len)
        }
    }

    fn wrap_prefix_slice(&self) -> &[f32] {
        self.wrap_prefix.as_deref().unwrap_or(&self.raw_prefix)
    }

    fn wrap_width(&self, rel: Range<usize>) -> f32 {
        let prefix = self.wrap_prefix_slice();
        let a = self.char_idx(rel.start);
        let b = self.char_idx(rel.end);
        (prefix[b] - prefix[a]).max(0.0)
    }

    fn raw_width(&self, rel: Range<usize>) -> f32 {
        let a = self.char_idx(rel.start);
        let b = self.char_idx(rel.end);
        (self.raw_prefix[b] - self.raw_prefix[a]).max(0.0)
    }

    fn raw_advances_for(&self, rel: Range<usize>) -> &[f32] {
        let a = self.char_idx(rel.start);
        let b = self.char_idx(rel.end);
        &self.raw_advances[a..b]
    }

    fn total_wrap_width(&self) -> f32 {
        *self.wrap_prefix_slice().last().unwrap_or(&0.0)
    }

    fn max_word_width(&self, text: &str) -> f32 {
        let mut max_w = 0.0_f32;
        let mut from = 0;
        let bytes = text.as_bytes();
        while from < bytes.len() {
            while from < bytes.len() && text[from..].starts_with(char::is_whitespace) {
                let c = text[from..].chars().next().unwrap();
                from += c.len_utf8();
            }
            if from >= bytes.len() {
                break;
            }
            let start = from;
            while from < bytes.len() && !text[from..].starts_with(char::is_whitespace) {
                let c = text[from..].chars().next().unwrap();
                from += c.len_utf8();
            }
            max_w = max_w.max(self.wrap_width(start..from));
        }
        max_w
    }
}

fn normalize_advances(adv: &mut Vec<f32>, char_count: usize) {
    if adv.len() != char_count {
        let sum: f32 = adv.iter().sum();
        let fill = if char_count > 0 && sum > 0.0 {
            sum / char_count as f32
        } else {
            0.0
        };
        adv.resize(char_count, fill);
    }
}

fn build_prefix(advances: &[f32]) -> Vec<f32> {
    let mut prefix = Vec::with_capacity(advances.len() + 1);
    prefix.push(0.0);
    let mut acc = 0.0;
    for &a in advances {
        acc += a;
        prefix.push(acc);
    }
    prefix
}

fn build_wrap_prefix(
    raw_advances: &[f32],
    code_spans: &[CodeWrapSpan],
    code_pad: f32,
) -> Option<Vec<f32>> {
    if code_spans.is_empty() {
        return None;
    }
    let mut prefix = Vec::with_capacity(raw_advances.len() + 1);
    prefix.push(0.0);
    let mut acc = 0.0;
    let mut span_idx = 0;
    for (ci, &a) in raw_advances.iter().enumerate() {
        while span_idx < code_spans.len() && code_spans[span_idx].c_end <= ci {
            span_idx += 1;
        }
        let mut delta = a;
        if let Some(span) = code_spans.get(span_idx) {
            if ci == span.c_start {
                delta += span.left_gap + if span.pad_left { code_pad } else { 0.0 };
            }
            if ci + 1 == span.c_end {
                delta += span.right_gap + if span.pad_right { code_pad } else { 0.0 };
            }
        }
        acc += delta;
        prefix.push(acc);
    }
    Some(prefix)
}

fn is_break_delim(b: u8) -> bool {
    matches!(
        b,
        b'/' | b'\\' | b'?' | b'&' | b'-' | b'_' | b'.' | b',' | b';' | b':' | b')' | b']' | b'}' | b'='
    )
}

fn is_code_break_delim(b: u8) -> bool {
    is_break_delim(b) || b == b'+'
}

fn is_grapheme_boundary(slice: &str, rel: usize) -> bool {
    if rel == 0 || rel >= slice.len() {
        return true;
    }
    unicode_segmentation::GraphemeCursor::new(rel, slice.len(), true)
        .is_boundary(slice, 0)
        .unwrap_or(false)
}

fn prev_grapheme_boundary(slice: &str, rel: usize) -> Option<usize> {
    slice
        .grapheme_indices(true)
        .take_while(|&(at, _)| at <= rel)
        .last()
        .map(|(at, _)| at)
        .filter(|&at| at > 0)
}

/// 基于预测量前缀和的 O(N) 折行：按字素簇不断开，顺序跟踪字符索引避免二分查找，
/// 遵守中文避头尾规则，超长 URL/路径优先在分隔符处换行。返回 `(字节范围, 字符范围)`。
fn wrap_measured(
    text: &str,
    measured: &MeasuredLine,
    width: f32,
) -> Vec<(Range<usize>, Range<usize>)> {
    let total_chars = measured.raw_advances.len();
    if text.is_empty() || measured.total_wrap_width() <= width {
        return vec![(0..text.len(), 0..total_chars)];
    }
    let prefix = measured.wrap_prefix_slice();
    let trim_end_range = |b_start: usize, b_end: usize, c_end: usize| -> (Range<usize>, usize) {
        let trimmed = text[b_start..b_end].trim_end();
        let new_b_end = b_start + trimmed.len();
        let drop_chars = if new_b_end == b_end {
            0
        } else {
            text[new_b_end..b_end].chars().count()
        };
        (b_start..new_b_end, c_end - drop_chars)
    };
    let mut lines = Vec::new();
    let (mut start, mut end, mut start_c, mut end_c, mut w) = (0usize, 0usize, 0usize, 0usize, 0.0f32);
    let mut char_pos = 0usize;
    let mut pieces = text.grapheme_indices(true).peekable();
    while let Some((from, g)) = pieces.next() {
        let from_c = char_pos;
        let mut to = from + g.len();
        let mut to_c = from_c + if g.len() == 1 { 1 } else { g.chars().count() };
        if g.len() == 1 && g.as_bytes()[0].is_ascii_graphic() {
            while let Some(&(i, next)) = pieces
                .peek()
                .filter(|(_, n)| n.len() == 1 && n.as_bytes()[0].is_ascii_graphic())
            {
                to = i + next.len();
                to_c += 1;
                pieces.next();
            }
        }
        char_pos = to_c;
        let piece = &text[from..to];
        let piece_w = (prefix[to_c] - prefix[from_c]).max(0.0);
        if w + piece_w <= width || start == end || piece_w <= 0.0 {
            end = to;
            end_c = to_c;
            w += piece_w;
        } else if let Some((at, at_c, moved_w)) = earlier_break_measured(text, start, from)
            .map(|at| {
                let at_c = from_c - text[at..from].chars().count();
                let moved_w = (prefix[from_c] - prefix[at_c]).max(0.0) + piece_w;
                (at, at_c, moved_w)
            })
            .filter(|&(_, _, moved_w)| moved_w <= width)
        {
            let (br, new_c_end) = trim_end_range(start, at, at_c);
            lines.push((br, start_c..new_c_end));
            (start, end, start_c, end_c, w) = (at, to, at_c, to_c, moved_w);
        } else {
            let (br, new_c_end) = trim_end_range(start, end, end_c);
            lines.push((br, start_c..new_c_end));
            let rest = piece.trim_start();
            let lead_bytes = piece.len() - rest.len();
            let lead_chars = if lead_bytes == 0 {
                0
            } else {
                piece[..lead_bytes].chars().count()
            };
            (start, end) = (from + lead_bytes, to);
            (start_c, end_c) = (from_c + lead_chars, to_c);
            w = if rest.is_empty() { 0.0 } else { piece_w };
        }
        // 单个词或长 URL 超过行宽：二分前缀和拆分；在循环外一次判断是否为纯 ASCII 以避免每行重扫余串。
        let ascii_token = w > width && text[start..end].bytes().all(|b| b < 0x80 && b != b'\r');
        while w > width {
            let (first_end, first_end_c, mut head, mut head_c) = if ascii_token {
                if end - start <= 1 {
                    break;
                }
                let first_end = start + 1;
                let first_end_c = start_c + 1;
                let limit = prefix[start_c] + width;
                let fit = prefix[start_c..=end_c]
                    .partition_point(|&p| p <= limit)
                    .saturating_sub(1);
                if fit == 0 {
                    lines.push((start..first_end, start_c..first_end_c));
                    start = first_end;
                    start_c = first_end_c;
                    w = (prefix[end_c] - prefix[start_c]).max(0.0);
                    continue;
                }
                let head_c = (start_c + fit).min(end_c);
                let head = (start + (head_c - start_c)).min(end);
                (first_end, first_end_c, head, head_c)
            } else {
                let slice = &text[start..end];
                let mut g_iter = slice.grapheme_indices(true);
                let Some((_, first_g)) = g_iter.next() else {
                    break;
                };
                if g_iter.next().is_none() {
                    break;
                }
                let first_end = start + first_g.len();
                let first_end_c = start_c
                    + if first_g.len() == 1 {
                        1
                    } else {
                        first_g.chars().count()
                    };
                let limit = prefix[start_c] + width;
                let fit = prefix[start_c..=end_c]
                    .partition_point(|&p| p <= limit)
                    .saturating_sub(1);
                if fit == 0 {
                    lines.push((start..first_end, start_c..first_end_c));
                    start = first_end;
                    start_c = first_end_c;
                    w = (prefix[end_c] - prefix[start_c]).max(0.0);
                    continue;
                }
                let mut head_c = (start_c + fit).min(end_c);
                let mut head = measured.char_byte_at(text.len(), head_c).min(end);
                if head < end && !is_grapheme_boundary(slice, head - start) {
                    head = prev_grapheme_boundary(slice, head - start)
                        .map_or(first_end, |rel| start + rel);
                    head_c = start_c + text[start..head].chars().count();
                }
                (first_end, first_end_c, head, head_c)
            };
            if head <= start {
                head = first_end;
                head_c = first_end_c;
            }
            if head < end && ascii_token {
                let min_delim_w = width * 0.45;
                let mut i = head;
                while i > start {
                    let cand_c = start_c + (i - start);
                    if prefix[cand_c] - prefix[start_c] < min_delim_w {
                        break;
                    }
                    if is_break_delim(text.as_bytes()[i - 1]) {
                        head = i;
                        head_c = cand_c;
                        break;
                    }
                    i -= 1;
                }
            }
            lines.push((start..head, start_c..head_c));
            start = head;
            start_c = head_c;
            w = (prefix[end_c] - prefix[start_c]).max(0.0);
        }
    }
    lines.push((start..end, start_c..end_c));
    lines
}

fn earlier_break_measured(text: &str, start: usize, mut at: usize) -> Option<usize> {
    let before = text[start..at].chars().next_back()?;
    let after = text[at..].chars().next();
    if !after.is_some_and(no_line_start) && !no_line_end(before) {
        return None;
    }
    let mut moved = false;
    loop {
        let before_char = text[start..at].chars().next_back()?;
        let after_char = text[at..].chars().next();
        if !after_char.is_some_and(no_line_start) && !no_line_end(before_char) {
            return moved.then_some(at);
        }
        if before_char.is_whitespace() {
            return None;
        }
        let (prev_rel, prev_g) = text[start..at].grapheme_indices(true).next_back()?;
        at = start + prev_rel;
        if prev_g.len() == 1 && prev_g.as_bytes()[0].is_ascii_graphic() {
            at = start
                + text[start..at]
                    .trim_end_matches(|c: char| c.is_ascii_graphic())
                    .len();
        }
        if at <= start {
            return None;
        }
        moved = true;
    }
}

fn run_font(look: TextLook, style: Style, chat: bool) -> Font {
    let base_size = if style.has(Style::SUP) || style.has(Style::SUB) || style.has(Style::NOTE) {
        (look.size * 0.78).max(9.0)
    } else if style.has(Style::SMALL) {
        (look.size - 1.5).max(10.0)
    } else {
        look.size
    };
    let font = if style.has(Style::CODE) {
        if chat {
            Font::mono((base_size - 0.5).max(11.0))
        } else {
            Font::mono((base_size - 1.0).max(10.0))
        }
    } else {
        Font::ui(base_size)
    };
    let font = font.weight(if style.has(Style::STRONG) {
        FontWeight::SEMIBOLD
    } else {
        look.weight
    });
    if style.has(Style::EMPHASIS) {
        font.italic()
    } else {
        font
    }
}

struct Layouter<'a, 'f> {
    app: &'a App,
    frame: &'a mut Frame<'f>,
    look: Look,
    out: Vec<MdItem>,
    codes: Vec<(Rect, String)>,
    links: Vec<(Rect, String)>,
    link_urls: Vec<String>,
    text_map: MdTextMap,
    list_depth: usize,
    quote_depth: usize,
    quote_muted: bool,
}

impl Layouter<'_, '_> {
    fn chat(&self) -> bool {
        self.look == Look::Chat
    }

    fn intern_link(&mut self, url: &str) -> usize {
        if let Some(idx) = self.link_urls.iter().position(|u| u == url) {
            idx
        } else {
            let idx = self.link_urls.len();
            self.link_urls.push(url.to_owned());
            idx
        }
    }

    fn body(&self) -> TextLook {
        let size = self.app.fonts.ui;
        TextLook {
            size,
            weight: FontWeight::NORMAL,
            tone: if self.quote_muted && self.chat() {
                MdTone::Muted
            } else {
                MdTone::Primary
            },
            line: self.look.line(size),
        }
    }

    fn heading_look(&self, level: u8, body: TextLook) -> TextLook {
        let chat = self.chat();
        let (size, weight, tone) = if chat {
            match level {
                1 => (body.size + 5.5, FontWeight::SEMIBOLD, MdTone::Primary),
                2 => (body.size + 3.5, FontWeight::SEMIBOLD, MdTone::Primary),
                3 => (body.size + 1.5, FontWeight::SEMIBOLD, MdTone::Primary),
                4 => (body.size + 0.5, FontWeight::SEMIBOLD, MdTone::Primary),
                5 => (body.size, FontWeight::SEMIBOLD, MdTone::Primary),
                _ => (body.size, FontWeight::MEDIUM, MdTone::Muted),
            }
        } else {
            let delta = match level {
                1 => 3.5,
                2 => 2.0,
                _ => 0.5,
            };
            (body.size + delta, FontWeight::NORMAL, MdTone::Primary)
        };
        TextLook {
            size,
            weight,
            tone,
            line: if chat {
                (size * 1.30).round().max(size + 4.0)
            } else {
                (size + 8.0).round()
            },
        }
    }

    /// 从 `(x, y)` 起按宽度 `room` 与对齐方式 `align` 折行排一段文字，返回下沿。
    fn inline(
        &mut self,
        (x, y): (f32, f32),
        room: f32,
        inline: &Inline,
        look: TextLook,
        align: Align,
    ) -> Option<f32> {
        let clean = Clean::new(inline);
        if clean.text.is_empty() {
            return None;
        }
        let code_pad = if self.chat() {
            CODE_PAD_CHAT
        } else {
            CODE_PAD_COMPACT
        };
        let mut from = 0;
        let mut measured_parts = Vec::new();
        for part in clean.text.split('\n') {
            let part_abs = from..from + part.len();
            let first = clean.runs.partition_point(|(r, _)| r.end <= part_abs.start);
            let run_slice = &clean.runs[first..];
            let measured = MeasuredLine::clean(
                self.frame,
                &clean,
                part_abs.clone(),
                run_slice,
                look,
                self.chat(),
                code_pad,
            );
            measured_parts.push((part_abs, first, measured));
            from += part.len() + 1;
        }
        self.inline_clean((x, y), room, &clean, &measured_parts, look, align, code_pad)
    }

    #[allow(clippy::too_many_arguments)]
    fn inline_clean(
        &mut self,
        (x, y): (f32, f32),
        room: f32,
        clean: &Clean,
        measured_parts: &[(Range<usize>, usize, MeasuredLine)],
        look: TextLook,
        align: Align,
        code_pad: f32,
    ) -> Option<f32> {
        if clean.text.is_empty() {
            return None;
        }
        let mut y = y;
        for (part_abs, first_run, measured) in measured_parts {
            let part = &clean.text[part_abs.clone()];
            let lines = wrap_measured(part, measured, room);
            let run_slice = &clean.runs[*first_run..];
            let mut run_cursor = 0;
            let mut consumed = part_abs.start;
            for (rel_line, c_range) in lines {
                let line = part_abs.start + rel_line.start..part_abs.start + rel_line.end;
                self.text_map
                    .plain
                    .push_str(&clean.text[consumed..line.start]);
                consumed = line.end;
                let line_x = match align {
                    Align::Center => {
                        let p = measured.wrap_prefix_slice();
                        let w = (p[c_range.end] - p[c_range.start]).max(0.0);
                        x + ((room - w) / 2.0).max(0.0)
                    }
                    Align::Right => {
                        let p = measured.wrap_prefix_slice();
                        let w = (p[c_range.end] - p[c_range.start]).max(0.0);
                        x + (room - w).max(0.0)
                    }
                    Align::None | Align::Left => x,
                };
                self.line(
                    clean,
                    part_abs.start,
                    measured,
                    run_slice,
                    &mut run_cursor,
                    (line_x, y),
                    line,
                    look,
                    code_pad,
                );
                y += look.line;
            }
            self.text_map
                .plain
                .push_str(&clean.text[consumed..part_abs.end]);
            self.text_map.plain.push('\n');
        }
        Some(y)
    }

    #[allow(clippy::too_many_arguments)]
    fn line(
        &mut self,
        clean: &Clean,
        part_base: usize,
        measured: &MeasuredLine,
        run_slice: &[(Range<usize>, Style)],
        run_cursor: &mut usize,
        (mut x, y): (f32, f32),
        line: Range<usize>,
        look: TextLook,
        code_pad: f32,
    ) {
        let chat = self.chat();
        let line_id = self.text_map.begin_line();
        while *run_cursor < run_slice.len() && run_slice[*run_cursor].0.end <= line.start {
            *run_cursor += 1;
        }
        let mut idx = *run_cursor;
        while idx < run_slice.len() {
            let (run, style) = &run_slice[idx];
            if run.start >= line.end {
                break;
            }
            let part = run.start.max(line.start)..run.end.min(line.end);
            if part.is_empty() {
                idx += 1;
                continue;
            }
            let rel_part = part.start - part_base..part.end - part_base;
            let font = run_font(look, *style, chat);
            let is_code = style.has(Style::CODE);
            let is_sup = style.has(Style::SUP) || style.has(Style::NOTE);
            let is_sub = style.has(Style::SUB);
            let raw_w = measured.raw_width(rel_part.clone());
            let (left_gap, right_gap, pad_left, pad_right) = if is_code {
                let (lg, rg) = clean.code_outer_pad(run, &part, chat);
                (
                    lg,
                    rg,
                    if part.start == run.start { code_pad } else { 0.0 },
                    if part.end == run.end { code_pad } else { 0.0 },
                )
            } else {
                (0.0, 0.0, 0.0, 0.0)
            };
            let w = raw_w + left_gap + right_gap + pad_left + pad_right;
            let mut text_x = x;
            let mut text_y = y;
            let mut text_w = raw_w;
            let mut text_h = look.line;
            let code_h = (look.size + 5.0).round();
            let mut link_x = x;
            let mut link_w = w;
            if is_code {
                let pill_x = x + left_gap;
                let pill_w = (w - left_gap - right_gap).max(0.0);
                let pill_y = y + (look.line - code_h) / 2.0;
                let code_rect = Rect::new(pill_x, pill_y, pill_w, code_h);
                self.out.push(MdItem::Rect {
                    rect: code_rect,
                    radius: [4.5; 4],
                    fill: MdFill::InlineCode,
                });
                text_x = pill_x + pad_left;
                text_y = pill_y;
                text_w = (pill_w - pad_left - pad_right).max(0.0);
                text_h = code_h;
                link_x = pill_x;
                link_w = pill_w;
            }
            if style.has(Style::MARK) {
                let mark_h = (look.size + 4.0).round();
                self.out.push(MdItem::Rect {
                    rect: Rect::new(x, y + (look.line - mark_h) / 2.0, w, mark_h),
                    radius: [3.0; 4],
                    fill: MdFill::Mark,
                });
            }
            if !is_code {
                if is_sup {
                    text_y = y - look.size * 0.20;
                } else if is_sub {
                    text_y = y + look.size * 0.14;
                }
            }
            let baseline = if is_code {
                None
            } else if is_sup || is_sub || style.has(Style::SMALL) {
                Some(font.size)
            } else {
                Some(look.size)
            };
            let ul_baseline = if is_sup || is_sub || style.has(Style::SMALL) {
                font.size
            } else {
                look.size
            };
            let piece = &clean.text[part];
            let advances = measured.raw_advances_for(rel_part);
            self.text_map.push_run_with_advances(
                Rect::new(text_x, y, text_w, look.line),
                line_id,
                piece,
                advances,
            );
            let link_url = if style.link > 0 {
                clean
                    .links
                    .get((style.link - 1) as usize)
                    .filter(|u| !u.is_empty())
            } else {
                None
            };
            self.out.push(MdItem::Text {
                rect: Rect::new(text_x, text_y, text_w.max(w), text_h),
                font,
                baseline,
                tone: if link_url.is_some() || style.link > 0 {
                    MdTone::Link
                } else {
                    look.tone
                },
                text: piece.to_owned(),
            });
            if let Some(url) = link_url {
                let rect = Rect::new(link_x, y, link_w, look.line);
                self.links.push((rect, url.clone()));
                let url_idx = self.intern_link(url);
                self.out.push(MdItem::Underline {
                    rect: Rect::new(text_x, y, text_w.max(1.0), look.line),
                    baseline: ul_baseline,
                    link_url: Some(url_idx),
                });
            } else if style.has(Style::UNDERLINE) {
                self.out.push(MdItem::Underline {
                    rect: Rect::new(text_x, y, text_w.max(1.0), look.line),
                    baseline: ul_baseline,
                    link_url: None,
                });
            }
            if style.has(Style::STRIKE) {
                self.out.push(MdItem::Strike(Rect::new(
                    link_x,
                    y + (look.line / 2.0).round(),
                    link_w,
                    1.0,
                )));
            }
            x += w;
            if run.end <= line.end {
                idx += 1;
                *run_cursor = idx;
            } else {
                *run_cursor = idx;
                break;
            }
        }
    }

    fn rule_fill(&mut self, x: f32, y: f32, room: f32, fill: MdFill) {
        self.out.push(MdItem::Rect {
            rect: Rect::new(x, y, room, 1.0),
            radius: [0.0; 4],
            fill,
        });
    }

    fn rule(&mut self, x: f32, y: f32, room: f32) {
        let fill = if self.chat() {
            MdFill::ChromeLine
        } else {
            MdFill::Separator
        };
        self.rule_fill(x, y, room, fill);
    }

    fn blocks(&mut self, x: f32, mut y: f32, room: f32, blocks: &[Block], top_level: bool) -> f32 {
        let chat = self.chat();
        let body = self.body();
        let mut first = true;
        for block in blocks {
            match block {
                Block::Heading(level, inline) => {
                    let look = self.heading_look(*level, body);
                    let before = match (first, chat, *level) {
                        (true, _, _) => 0.0,
                        (_, true, 1) => 22.0,
                        (_, true, 2) => 18.0,
                        (_, true, 3) => 14.0,
                        (_, true, _) => 10.0,
                        (_, false, 1 | 2) => 14.0,
                        (_, false, _) => 9.0,
                    };
                    let Some(end) = self.inline((x, y + before), room, inline, look, inline.align)
                    else {
                        continue;
                    };
                    y = end;
                    if chat {
                        y += match *level {
                            1 => 8.0,
                            2 => 6.0,
                            3 => 5.0,
                            _ => 4.0,
                        };
                    } else if *level <= 2 {
                        self.rule(x, y + 3.0, room);
                        y += 11.0;
                    } else {
                        y += 4.0;
                    }
                }
                Block::Paragraph(inline) => {
                    let Some(end) = self.inline((x, y), room, inline, body, inline.align) else {
                        continue;
                    };
                    y = end
                        + match (top_level, chat) {
                            (true, true) => 10.0,
                            (true, false) => 8.0,
                            (false, _) => 4.0,
                        };
                }
                Block::Code { lang, text, .. } => y = self.code(x, y, room, lang, text, false),
                Block::Math(expr, _) => y = self.code(x, y, room, "latex", expr, true),
                Block::Quote(alert, inner) => {
                    if let Some(kind) = *alert {
                        let start = y;
                        let bg_at = self.out.len();
                        let (pad_left, pad_right) = if room < 260.0 {
                            (14.0, 10.0)
                        } else {
                            (18.0, 14.0)
                        };
                        let pad_y = 10.0;
                        let inner_x = x + pad_left;
                        let inner_w = (room - pad_left - pad_right).max(0.0);
                        let title_y = start + pad_y;
                        let title_font = Font::ui(body.size).weight(FontWeight::SEMIBOLD);
                        self.out.push(MdItem::AlertIcon {
                            center: (inner_x + 7.0, title_y + body.line / 2.0),
                            alert: kind,
                        });
                        // 提示块标题不写入 text_map，保持 plain_text 与原始正文一致。
                        self.out.push(MdItem::Text {
                            rect: Rect::new(
                                inner_x + 22.0,
                                title_y,
                                (inner_w - 22.0).max(0.0),
                                body.line,
                            ),
                            font: title_font,
                            baseline: Some(body.size),
                            tone: MdTone::Alert(kind),
                            text: alert_title(kind).to_owned(),
                        });
                        let body_start = title_y + body.line + 4.0;
                        let body_items_start = self.out.len();
                        let prev_muted = self.quote_muted;
                        self.quote_muted = false;
                        self.quote_depth += 1;
                        let _ = self.blocks(inner_x, body_start, inner_w, inner, false);
                        self.quote_depth -= 1;
                        self.quote_muted = prev_muted;
                        let content_bottom = items_bottom(&self.out[body_items_start..])
                            .unwrap_or(title_y + body.line)
                            .max(title_y + body.line);
                        let card_h = (content_bottom + pad_y - start).max(body.line + pad_y * 2.0);
                        self.out.insert(
                            bg_at,
                            MdItem::Rect {
                                rect: Rect::new(x, start, room, card_h),
                                radius: [10.0; 4],
                                fill: MdFill::AlertBg(kind),
                            },
                        );
                        self.out.insert(
                            bg_at + 1,
                            MdItem::Rect {
                                rect: Rect::new(x + 5.0, start + 9.0, 3.0, (card_h - 18.0).max(8.0)),
                                radius: [1.5; 4],
                                fill: MdFill::AlertBar(kind),
                            },
                        );
                        y = start + card_h + if top_level && chat { 10.0 } else { 6.0 };
                    } else if chat {
                        let start = y;
                        let bg_at = self.out.len();
                        let nested = self.quote_depth > 0;
                        let (pad_left, pad_right, pad_y, bar_w, bg_fill, bar_fill) = if nested {
                            (
                                13.0,
                                9.0,
                                7.0,
                                2.5,
                                MdFill::NestedQuoteBg,
                                MdFill::NestedQuoteBar,
                            )
                        } else {
                            (
                                if room < 280.0 { 15.0 } else { 18.0 },
                                if room < 280.0 { 10.0 } else { 14.0 },
                                9.0,
                                3.0,
                                MdFill::QuoteBg,
                                MdFill::QuoteBar,
                            )
                        };
                        let inner_x = x + pad_left;
                        let inner_w = (room - pad_left - pad_right).max(0.0);
                        let body_start = start + pad_y;
                        let body_items_start = self.out.len();
                        let prev_muted = self.quote_muted;
                        self.quote_muted = true;
                        self.quote_depth += 1;
                        let _ = self.blocks(inner_x, body_start, inner_w, inner, false);
                        self.quote_depth -= 1;
                        self.quote_muted = prev_muted;
                        let content_bottom = items_bottom(&self.out[body_items_start..])
                            .unwrap_or(body_start + body.line)
                            .max(body_start + body.line);
                        let card_h = content_bottom + pad_y - start;
                        let radius = if nested { 8.0 } else { 10.0 };
                        let bar_inset = if nested { 7.0 } else { 8.0 };
                        self.out.insert(
                            bg_at,
                            MdItem::Rect {
                                rect: Rect::new(x, start, room, card_h),
                                radius: [radius; 4],
                                fill: bg_fill,
                            },
                        );
                        self.out.insert(
                            bg_at + 1,
                            MdItem::Rect {
                                rect: Rect::new(
                                    x + 5.0,
                                    start + bar_inset,
                                    bar_w,
                                    (card_h - bar_inset * 2.0).max(8.0),
                                ),
                                radius: [bar_w / 2.0; 4],
                                fill: bar_fill,
                            },
                        );
                        y = start + card_h + if top_level { 10.0 } else { 4.0 };
                    } else {
                        let start = y;
                        y = self.blocks(x + 12.0, y, (room - 12.0).max(0.0), inner, false);
                        let bar_h = (y - start - 6.0).max(0.0);
                        if bar_h > 0.0 {
                            self.out.push(MdItem::Rect {
                                rect: Rect::new(x + 2.0, start + 2.0, 2.5, bar_h),
                                radius: [1.0; 4],
                                fill: MdFill::AccentBar,
                            });
                        }
                        y += 4.0;
                    }
                }
                Block::List(start, items) => {
                    let list_start = y;
                    let bullet = match self.list_depth {
                        0 => "•",
                        1 => "◦",
                        _ => "▪",
                    };
                    let marker_font = if chat && start.is_some() {
                        Font::ui(body.size).weight(FontWeight::MEDIUM)
                    } else {
                        Font::ui(body.size)
                    };
                    let bullet_w = if start.is_none() {
                        self.frame.measure(marker_font, bullet)
                    } else {
                        0.0
                    };
                    let marker_text = |i: usize| match start {
                        Some(n) => format!("{}.", n + i as u64),
                        None => bullet.to_owned(),
                    };
                    // 编号位数多时加宽缩进，编号靠右对齐；任务勾选框预留固定宽度。
                    let widest = (items.iter().enumerate())
                        .map(|(i, item)| {
                            if item.task.is_some() {
                                16.0
                            } else if start.is_none() {
                                bullet_w
                            } else {
                                self.frame.measure(marker_font, &marker_text(i))
                            }
                        })
                        .fold(0.0, f32::max);
                    let indent = if chat && self.list_depth >= 1 && room < 220.0 {
                        let min_indent = if room < 140.0 { 14.0 } else { 18.0 };
                        (widest + 6.0).max(min_indent).ceil()
                    } else {
                        (widest + 10.0).max(22.0).ceil()
                    };
                    let show_guide = chat && self.list_depth >= 1;
                    self.list_depth += 1;
                    for (i, item) in items.iter().enumerate() {
                        let first_line_h = match item.blocks.first() {
                            Some(Block::Heading(level, _)) => self.heading_look(*level, body).line,
                            _ => body.line,
                        };
                        if let Some(done) = item.task {
                            let size = 14.0;
                            let cx = (x + indent - 7.0 - size).max(x);
                            let cy = y + (first_line_h - size) / 2.0;
                            self.out.push(MdItem::Checkbox {
                                rect: Rect::new(cx, cy, size, size),
                                checked: done,
                            });
                        } else {
                            let text = marker_text(i);
                            let w = if start.is_none() {
                                bullet_w
                            } else {
                                self.frame.measure(marker_font, &text)
                            };
                            // 无序圆点与 14px 任务勾选框共用同一垂直中轴，避免混排列表左右跳动。
                            let marker_x = if start.is_none() {
                                (x + indent - 14.0 - w / 2.0).max(x)
                            } else {
                                (x + indent - 7.0 - w).max(x)
                            };
                            self.out.push(MdItem::Text {
                                rect: Rect::new(marker_x, y, w, first_line_h),
                                font: marker_font,
                                baseline: Some(body.size),
                                tone: MdTone::Muted,
                                text,
                            });
                        }
                        y = self.blocks(
                            x + indent,
                            y,
                            (room - indent).max(0.0),
                            &item.blocks,
                            false,
                        );
                        if chat && i + 1 < items.len() {
                            let multi_para = item.blocks.len() > 1
                                && matches!(item.blocks.last(), Some(Block::Paragraph(_)));
                            y += if multi_para { 4.0 } else { 2.0 };
                        }
                    }
                    self.list_depth -= 1;
                    if show_guide {
                        let guide_h = (y - list_start - 6.0).max(0.0);
                        if guide_h >= 8.0 {
                            self.out.push(MdItem::Rect {
                                rect: Rect::new((x - 6.0).max(0.0), list_start + 3.0, 1.0, guide_h),
                                radius: [0.5; 4],
                                fill: MdFill::ListGuide,
                            });
                        }
                    }
                    y += if top_level && chat {
                        6.0
                    } else if chat {
                        2.0
                    } else {
                        4.0
                    };
                }
                Block::Table(aligns, rows, has_header) => {
                    if rows.is_empty() {
                        continue;
                    }
                    y = self.table(x, y, room, aligns, rows, *has_header);
                }
                Block::Rule(_) => {
                    self.rule(x, y + 6.0, room);
                    y += 16.0;
                }
                Block::Details {
                    summary, blocks, ..
                } => {
                    if chat {
                        let start = y;
                        let bg_at = self.out.len();
                        let pad_x = 14.0;
                        let pad_y = 8.0;
                        let inner_w = (room - pad_x * 2.0).max(0.0);
                        let summary_look = TextLook {
                            weight: FontWeight::MEDIUM,
                            tone: MdTone::Primary,
                            ..body
                        };
                        self.out.push(MdItem::DetailsChevron {
                            center: (x + pad_x + 5.0, start + pad_y + body.line / 2.0),
                        });
                        let summary_end = self
                            .inline(
                                (x + pad_x + 18.0, start + pad_y),
                                (inner_w - 18.0).max(0.0),
                                summary,
                                summary_look,
                                summary.align,
                            )
                            .unwrap_or(start + pad_y + body.line);
                        let head_bottom = summary_end + pad_y;
                        let body_bottom = if !blocks.is_empty() {
                            self.rule_fill(x, head_bottom, room, MdFill::ChromeLine);
                            let body_start = head_bottom + pad_y;
                            let body_items_start = self.out.len();
                            let _ = self.blocks(x + pad_x, body_start, inner_w, blocks, false);
                            let content_bottom = items_bottom(&self.out[body_items_start..])
                                .unwrap_or(body_start + body.line)
                                .max(body_start + body.line);
                            content_bottom + pad_y
                        } else {
                            head_bottom
                        };
                        let card_h = (body_bottom - start).max(body.line + pad_y * 2.0);
                        self.out.insert(
                            bg_at,
                            MdItem::Rect {
                                rect: Rect::new(x, start, room, head_bottom - start),
                                radius: if blocks.is_empty() {
                                    [10.0; 4]
                                } else {
                                    [10.0, 10.0, 0.0, 0.0]
                                },
                                fill: MdFill::QuoteBg,
                            },
                        );
                        self.out.push(MdItem::Border(
                            Rect::new(x, start, room, card_h),
                            10.0,
                            MdBorder::ChromeLine,
                        ));
                        y = start + card_h + if top_level { 10.0 } else { 4.0 };
                    } else {
                        let muted = TextLook {
                            tone: MdTone::Muted,
                            ..body
                        };
                        if let Some(end) = self.inline((x, y), room, summary, muted, summary.align)
                        {
                            y = end + 2.0;
                        }
                        y = self.blocks(x + 10.0, y, (room - 10.0).max(0.0), blocks, false);
                    }
                }
                Block::Footnote(_, inner) => y = self.blocks(x, y, room, inner, false),
            }
            first = false;
        }
        y
    }

    fn code(
        &mut self,
        x: f32,
        y: f32,
        room: f32,
        lang: &str,
        text: &str,
        is_math: bool,
    ) -> f32 {
        if text.is_empty() {
            return y;
        }
        let chat = self.chat();
        let font = Font::mono(self.app.fonts.ui_small.max(11.0));
        let (pad_x, pad_top, pad_bottom, line_h) = if chat {
            (
                if room < 200.0 { 10.0 } else { 14.0 },
                10.0,
                12.0,
                (font.size * 1.65).round().max(18.0),
            )
        } else {
            (10.0, 10.0, 10.0, (font.size * 1.45).round().max(16.0))
        };
        let source = text.replace('\t', "    ");
        let line_count = source.lines().count();
        let mono_cell = self.frame.advance(font, '0');
        let show_gutter = chat && !is_math && line_count >= 2 && room >= 240.0;
        let (gutter_w, code_x, inner_w) = if show_gutter {
            let digits = line_count.to_string().len();
            let gw = (digits as f32 * mono_cell).ceil() + 16.0;
            (gw, x + gw + 10.0, (room - gw - 10.0 - pad_x).max(0.0))
        } else {
            (0.0, x + pad_x, (room - pad_x * 2.0).max(0.0))
        };
        let language = (chat && source.len() <= HIGHLIGHT_LIMIT)
            .then(|| winc_syntax::fence(lang))
            .flatten();
        let tokens = language.map_or_else(Vec::new, |l| winc_syntax::highlight_block(l, &source));

        let top = y + 2.0;
        let header = if chat { CODE_HEADER } else { 0.0 };
        let mut line_y = top + header + pad_top;
        let background = self.out.len();
        for (row, line) in source.lines().enumerate() {
            let spans = tokens.get(row).map_or(&[][..], Vec::as_slice);
            let is_ascii = mono_cell > 0.0 && line.bytes().all(|b| (0x20..=0x7e).contains(&b));
            if is_ascii {
                for (visual_idx, (offset, part)) in
                    wrap_code_ascii(line, inner_w, mono_cell).into_iter().enumerate()
                {
                    if show_gutter {
                        self.push_gutter_mark(
                            font,
                            mono_cell,
                            x,
                            gutter_w,
                            line_y,
                            line_h,
                            row,
                            visual_idx,
                        );
                    }
                    let line_id = self.text_map.begin_line();
                    self.code_line_ascii(
                        font,
                        mono_cell,
                        line_id,
                        (code_x, line_y),
                        line_h,
                        (offset, part),
                        spans,
                    );
                    line_y += line_h;
                }
            } else {
                let advances = self.frame.advances_in(font, line, 0..line.len());
                for (visual_idx, seg) in
                    wrap_code_unicode(line, &advances, inner_w).into_iter().enumerate()
                {
                    if show_gutter {
                        self.push_gutter_mark(
                            font,
                            mono_cell,
                            x,
                            gutter_w,
                            line_y,
                            line_h,
                            row,
                            visual_idx,
                        );
                    }
                    let line_id = self.text_map.begin_line();
                    self.code_line_unicode(
                        font,
                        line_id,
                        (code_x, line_y),
                        line_h,
                        seg.char_start,
                        &line[seg.byte_start..seg.byte_end],
                        &advances[seg.char_start..seg.char_end],
                        spans,
                    );
                    line_y += line_h;
                }
            }
            self.text_map.plain.push('\n');
        }
        let radius = if chat { 10.0 } else { RADIUS_ROW };
        let rect = Rect::new(x, top, room, line_y + pad_bottom - top);
        self.out.insert(
            background,
            MdItem::Rect {
                rect,
                radius: [radius; 4],
                fill: MdFill::GroupBg,
            },
        );
        if chat {
            self.out.insert(
                background + 1,
                MdItem::Rect {
                    rect: Rect::new(x, top, room, CODE_HEADER),
                    radius: [radius, radius, 0.0, 0.0],
                    fill: MdFill::CodeHeader,
                },
            );
            self.out.insert(
                background + 2,
                MdItem::Rect {
                    rect: Rect::new(x, top + CODE_HEADER, room, 1.0),
                    radius: [0.0; 4],
                    fill: MdFill::ChromeLine,
                },
            );
            if show_gutter {
                let line_top = top + CODE_HEADER + 1.0;
                self.out.push(MdItem::Rect {
                    rect: Rect::new(
                        x + gutter_w,
                        line_top,
                        1.0,
                        (rect.bottom() - line_top).max(0.0),
                    ),
                    radius: [0.0; 4],
                    fill: MdFill::CodeGutterLine,
                });
            }
            self.out
                .push(MdItem::Border(rect, radius, MdBorder::ChromeLine));
            let size = self.app.fonts.ui_small;
            let header_font = Font::ui(size).weight(FontWeight::MEDIUM);
            let raw_label = match language {
                Some(l) => l.name.to_owned(),
                None if !lang.trim().is_empty() => lang.trim().to_owned(),
                None => t!("agents-chat-code-plain").to_owned(),
            };
            let label_room = (room - pad_x - 40.0).max(0.0);
            let label =
                super::agents::truncate_text(self.frame, header_font, &raw_label, label_room);
            self.out.push(MdItem::Text {
                rect: Rect::new(x + pad_x, top, label_room, CODE_HEADER),
                font: header_font,
                baseline: Some(size),
                tone: MdTone::Muted,
                text: label,
            });
            let header = Rect::new(x, top, room, CODE_HEADER);
            self.codes.push((header, text.to_owned()));
        }
        rect.bottom() + if chat { 12.0 } else { 10.0 }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_gutter_mark(
        &mut self,
        font: Font,
        mono_cell: f32,
        x: f32,
        gutter_w: f32,
        line_y: f32,
        line_h: f32,
        row: usize,
        visual_idx: usize,
    ) {
        let num_text = if visual_idx == 0 {
            (row + 1).to_string()
        } else {
            "·".to_owned()
        };
        let char_w = if visual_idx == 0 {
            num_text.len() as f32 * mono_cell
        } else {
            mono_cell
        };
        let num_x = (x + gutter_w - 8.0 - char_w).max(x + 2.0);
        // 行号仅作视觉装饰，不写入 text_map，避免污染划词选区和复制内容。
        self.out.push(MdItem::Text {
            rect: Rect::new(num_x, line_y, char_w, line_h),
            font,
            baseline: None,
            tone: MdTone::Subtle,
            text: num_text,
        });
    }

    /// 纯 ASCII 代码显示行：O(1) 字符宽度与线性词法游标，零重测与零字符分配。
    #[allow(clippy::too_many_arguments)]
    fn code_line_ascii(
        &mut self,
        font: Font,
        cell: f32,
        line_id: usize,
        (mut x, y): (f32, f32),
        line_h: f32,
        (offset, part): (usize, &str),
        spans: &[winc_syntax::Token],
    ) {
        if part.is_empty() {
            return;
        }
        let end_col = offset + part.len();
        let mut cursor = spans.partition_point(|s| s.end <= offset);
        let mut col = offset;
        while col < end_col {
            while cursor < spans.len() && spans[cursor].end <= col {
                cursor += 1;
            }
            let (next_col, kind) = match spans.get(cursor) {
                Some(s) if s.start <= col => (s.end.min(end_col), Some(s.kind)),
                Some(s) => (s.start.min(end_col), None),
                None => (end_col, None),
            };
            let text = &part[col - offset..next_col - offset];
            let w = text.len() as f32 * cell;
            let rect = Rect::new(x, y, w, line_h);
            self.text_map.push_mono_ascii_run(rect, line_id, text, cell);
            self.out.push(MdItem::Text {
                rect,
                font,
                baseline: None,
                tone: kind.map_or(MdTone::Primary, MdTone::Token),
                text: text.to_owned(),
            });
            x += w;
            col = next_col;
        }
    }

    /// 含 Unicode 的代码显示行：复用整行预测量 `advances` 与线性词法游标。
    #[allow(clippy::too_many_arguments)]
    fn code_line_unicode(
        &mut self,
        font: Font,
        line_id: usize,
        (mut x, y): (f32, f32),
        line_h: f32,
        offset: usize,
        part: &str,
        advances: &[f32],
        spans: &[winc_syntax::Token],
    ) {
        if part.is_empty() {
            return;
        }
        let total_chars = advances.len();
        let end_col = offset + total_chars;
        let mut cursor = spans.partition_point(|s| s.end <= offset);
        let mut col = offset;
        let mut byte_pos = 0;
        let mut chars_iter = part.char_indices();
        while col < end_col {
            while cursor < spans.len() && spans[cursor].end <= col {
                cursor += 1;
            }
            let (next_col, kind) = match spans.get(cursor) {
                Some(s) if s.start <= col => (s.end.min(end_col), Some(s.kind)),
                Some(s) => (s.start.min(end_col), None),
                None => (end_col, None),
            };
            let count = next_col - col;
            let next_byte = if next_col >= end_col {
                part.len()
            } else {
                let mut target = part.len();
                for _ in 0..count {
                    if let Some((i, c)) = chars_iter.next() {
                        target = i + c.len_utf8();
                    }
                }
                target
            };
            let text = &part[byte_pos..next_byte];
            let seg_adv = &advances[col - offset..next_col - offset];
            let w: f32 = seg_adv.iter().sum();
            let rect = Rect::new(x, y, w, line_h);
            self.text_map
                .push_run_with_advances(rect, line_id, text, seg_adv);
            self.out.push(MdItem::Text {
                rect,
                font,
                baseline: None,
                tone: kind.map_or(MdTone::Primary, MdTone::Token),
                text: text.to_owned(),
            });
            x += w;
            col = next_col;
            byte_pos = next_byte;
        }
    }

    fn table(
        &mut self,
        x: f32,
        y: f32,
        room: f32,
        aligns: &[Align],
        rows: &[Vec<Inline>],
        has_header: bool,
    ) -> f32 {
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return y;
        }
        let chat = self.chat();
        let avg_col = room / cols as f32;
        let (pad_x, pad_y) = if chat {
            (
                if avg_col >= 120.0 {
                    14.0
                } else if avg_col >= 80.0 {
                    10.0
                } else {
                    6.0
                },
                if avg_col >= 80.0 { 8.5 } else { 6.5 },
            )
        } else {
            (10.0, 6.0)
        };
        let radius = if chat { 10.0 } else { RADIUS_ROW };
        let cell_size = if chat && avg_col < 76.0 && cols >= 4 {
            (self.app.fonts.ui_small - 1.0).max(10.0)
        } else {
            self.app.fonts.ui_small
        };
        let cell_line = if chat {
            (cell_size * 1.58).round().max(17.0)
        } else {
            (cell_size * 1.42).round().max(15.0)
        };
        let cell_look = |header: bool, col: usize| TextLook {
            size: cell_size,
            weight: if header && chat {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            },
            tone: if header || col == 0 || chat {
                MdTone::Primary
            } else {
                MdTone::Muted
            },
            line: cell_line,
        };
        let base_code_pad = if chat {
            CODE_PAD_CHAT
        } else {
            CODE_PAD_COMPACT
        };

        let min_floor = avg_col.clamp(16.0, 52.0);
        let mut natural = vec![min_floor; cols];
        let mut min_w = vec![min_floor; cols];
        type MeasuredPart = (Range<usize>, usize, MeasuredLine);
        let mut prepared: Vec<Vec<(Clean, Vec<MeasuredPart>)>> = Vec::with_capacity(rows.len());

        for (r, row) in rows.iter().enumerate() {
            let header = has_header && r == 0;
            let mut row_prep = Vec::with_capacity(row.len());
            for (c, cell) in row.iter().enumerate() {
                let look = cell_look(header, c);
                let clean = Clean::new(cell);
                let mut parts = Vec::new();
                let mut max_line_w = 0.0_f32;
                let mut max_word_w = 0.0_f32;
                if !clean.text.is_empty() {
                    let mut from = 0;
                    for part in clean.text.split('\n') {
                        let part_abs = from..from + part.len();
                        let first = clean.runs.partition_point(|(rng, _)| rng.end <= part_abs.start);
                        let measured = MeasuredLine::clean(
                            self.frame,
                            &clean,
                            part_abs.clone(),
                            &clean.runs[first..],
                            look,
                            chat,
                            base_code_pad,
                        );
                        max_line_w = max_line_w.max(measured.total_wrap_width());
                        if chat && (header || clean.text.chars().count() <= 12) {
                            max_word_w = max_word_w.max(measured.max_word_width(part));
                        }
                        parts.push((part_abs, first, measured));
                        from += part.len() + 1;
                    }
                }
                let cell_nat = max_line_w.ceil() + pad_x * 2.0 + 1.0;
                if chat {
                    natural[c] = natural[c].max(cell_nat.min(room * 0.58));
                    if header || (clean.text.chars().count() <= 12 && cell_nat <= avg_col * 1.15) {
                        let req = (max_word_w + pad_x * 2.0 + 2.0)
                            .min(avg_col * 1.15)
                            .max(16.0);
                        min_w[c] = min_w[c].max(req);
                    }
                } else {
                    natural[c] = natural[c].max(cell_nat.min(room * 0.55));
                }
                row_prep.push((clean, parts));
            }
            prepared.push(row_prep);
        }

        if chat {
            for c in 0..cols {
                min_w[c] = min_w[c].min(natural[c]);
            }
        }
        let nat_total: f32 = natural.iter().sum();
        let (width, mut col_w) = if chat && nat_total <= room {
            (nat_total, natural)
        } else if chat {
            let width = room;
            let mut col_w = min_w.clone();
            let min_sum: f32 = col_w.iter().sum();
            if min_sum >= width {
                if min_sum > 0.0 {
                    let scale = width / min_sum;
                    for w in &mut col_w {
                        *w *= scale;
                    }
                }
            } else {
                let mut remaining = width - min_sum;
                let mut capped = vec![false; cols];
                for _ in 0..2 {
                    if remaining <= 0.5 {
                        break;
                    }
                    let total_weight: f32 = (0..cols)
                        .filter(|&c| !capped[c])
                        .map(|c| (natural[c] - col_w[c]).max(0.0).sqrt())
                        .sum();
                    if total_weight <= 0.0 {
                        break;
                    }
                    let mut any_capped = false;
                    for c in 0..cols {
                        if capped[c] {
                            continue;
                        }
                        let weight = (natural[c] - col_w[c]).max(0.0).sqrt();
                        if weight <= 0.0 {
                            capped[c] = true;
                            continue;
                        }
                        let add = remaining * (weight / total_weight);
                        let cap = (natural[c] - col_w[c]).max(0.0);
                        if add >= cap {
                            col_w[c] += cap;
                            capped[c] = true;
                            any_capped = true;
                        } else {
                            col_w[c] += add;
                        }
                    }
                    if any_capped {
                        // 第二轮按剩余权重重新分配未触顶列。
                        let open_sum: f32 = col_w.iter().sum();
                        remaining = (width - open_sum).max(0.0);
                    } else {
                        break;
                    }
                }
            }
            (width, col_w)
        } else {
            let width = room;
            let total = nat_total.max(1.0);
            let col_w: Vec<f32> = natural.iter().map(|&w| (w / total) * width).collect();
            (width, col_w)
        };
        // 兜底缩放：极窄宽度下多列总宽绝不突破可用宽度 `width`。
        let sum: f32 = col_w.iter().sum();
        if sum > width + 0.5 && sum > 0.0 {
            let scale = width / sum;
            for w in &mut col_w {
                *w *= scale;
            }
        }

        let top = y + 2.0;
        let background = self.out.len();
        let body_rows = if has_header {
            rows.len().saturating_sub(1)
        } else {
            rows.len()
        };
        let mut row_y = top;
        let row_count = prepared.len();
        for (r, row_prep) in prepared.iter_mut().enumerate() {
            let header = has_header && r == 0;
            let body_idx = if has_header { r.saturating_sub(1) } else { r };
            let last_row = r + 1 == row_count;
            let row_start = self.out.len();
            let mut bottom = row_y + pad_y + cell_look(header, 0).line;
            let mut cell_x = x;
            for (c, (clean, parts)) in row_prep.iter_mut().enumerate() {
                let col_align = aligns.get(c).copied().unwrap_or(Align::None);
                let cell_pad_x = if chat {
                    pad_x.min((col_w[c] * 0.16).max(3.0))
                } else {
                    pad_x.min((col_w[c] - 12.0).max(4.0) / 2.0)
                };
                let cell_room = (col_w[c] - cell_pad_x * 2.0).max(8.0);
                let code_pad = if chat && cell_room < 80.0 {
                    let clamped = CODE_PAD_COMPACT.min(cell_pad_x);
                    if (clamped - base_code_pad).abs() > 0.01 {
                        for (_, _, m) in parts.iter_mut() {
                            if m.has_code() {
                                m.recompute_wrap_prefix(clamped);
                            }
                        }
                    }
                    clamped
                } else {
                    base_code_pad
                };
                let at = (cell_x + cell_pad_x, row_y + pad_y);
                if let Some(end) =
                    self.inline_clean(at, cell_room, clean, parts, cell_look(header, c), col_align, code_pad)
                {
                    bottom = bottom.max(end);
                }
                cell_x += col_w[c];
            }
            let row_h = bottom + pad_y - row_y;
            if header {
                self.out.insert(
                    row_start,
                    MdItem::Rect {
                        rect: Rect::new(x, row_y, width, row_h),
                        radius: [radius, radius, 0.0, 0.0],
                        fill: MdFill::TableHead,
                    },
                );
            } else {
                if chat && body_rows >= 4 && body_idx % 2 == 1 {
                    let stripe_r = if last_row {
                        [0.0, 0.0, radius, radius]
                    } else {
                        [0.0; 4]
                    };
                    self.out.insert(
                        row_start,
                        MdItem::Rect {
                            rect: Rect::new(x, row_y, width, row_h),
                            radius: stripe_r,
                            fill: MdFill::TableStripe,
                        },
                    );
                }
                if r > 0 {
                    let line_fill = if chat {
                        MdFill::ChromeLine
                    } else {
                        MdFill::Separator
                    };
                    self.rule_fill(x, row_y, width, line_fill);
                }
            }
            row_y += row_h;
        }
        let table_h = row_y - top;
        let rect = Rect::new(x, top, width, table_h);
        if chat {
            let mut div_x = x;
            for &cw in col_w.iter().take(cols.saturating_sub(1)) {
                div_x += cw;
                self.out.push(MdItem::Rect {
                    rect: Rect::new(div_x, top, 1.0, table_h),
                    radius: [0.0; 4],
                    fill: MdFill::TableColLine,
                });
            }
            self.out
                .push(MdItem::Border(rect, radius, MdBorder::ChromeLine));
        } else {
            self.out.insert(
                background,
                MdItem::Rect {
                    rect,
                    radius: [radius; 4],
                    fill: MdFill::GroupBg,
                },
            );
        }
        rect.bottom() + if chat { 12.0 } else { 10.0 }
    }
}

/// 纯 ASCII 代码行快速折行：O(1) 计算最大列数，优先在后半行空格或代码分隔符处断开。
fn wrap_code_ascii(line: &str, width: f32, cell: f32) -> Vec<(usize, &str)> {
    let bytes = line.as_bytes();
    if bytes.is_empty() {
        return vec![(0, "")];
    }
    let max_cols = (width / cell).floor().max(1.0) as usize;
    if bytes.len() <= max_cols {
        return vec![(0, line)];
    }
    let min_break = (max_cols / 2).max(1);
    let mut out = Vec::new();
    let mut start = 0;
    while bytes.len() - start > max_cols {
        let limit = start + max_cols;
        let search_from = start + min_break;
        let mut space_break = None;
        let mut delim_break = None;
        for i in (search_from..limit).rev() {
            let b = bytes[i];
            if b == b' ' {
                space_break = Some(i + 1);
                break;
            }
            if delim_break.is_none() && is_code_break_delim(b) {
                delim_break = Some(i + 1);
            }
        }
        let end = space_break.or(delim_break).unwrap_or(limit);
        let end = end.max(start + 1);
        out.push((start, &line[start..end]));
        start = end;
    }
    out.push((start, &line[start..]));
    out
}

#[derive(Clone, Copy)]
struct CodeSegment {
    byte_start: usize,
    byte_end: usize,
    char_start: usize,
    char_end: usize,
}

/// 含 Unicode 的代码行折行：复用整行预测量 `advances`，按字素簇不断开，优先在后半行空格或分隔符处换行。
fn wrap_code_unicode(line: &str, advances: &[f32], width: f32) -> Vec<CodeSegment> {
    if line.is_empty() {
        return vec![CodeSegment {
            byte_start: 0,
            byte_end: 0,
            char_start: 0,
            char_end: 0,
        }];
    }
    let total_w: f32 = advances.iter().sum();
    if total_w <= width {
        return vec![CodeSegment {
            byte_start: 0,
            byte_end: line.len(),
            char_start: 0,
            char_end: advances.len(),
        }];
    }
    let mut out = Vec::new();
    let (mut start_b, mut start_c, mut used) = (0usize, 0usize, 0.0_f32);
    let mut space: Option<(usize, usize, f32)> = None;
    let mut delim: Option<(usize, usize, f32)> = None;
    let mut char_pos = 0usize;

    for (at, g) in line.grapheme_indices(true) {
        let g_chars = g.chars().count();
        let g_w: f32 = advances
            .get(char_pos..char_pos + g_chars)
            .map_or(0.0, |s| s.iter().sum());
        if used + g_w > width && at > start_b {
            let min_w = width * 0.45;
            let chosen = space
                .take()
                .filter(|&(_, _, bw)| bw > min_w)
                .or_else(|| delim.take().filter(|&(_, _, bw)| bw > min_w))
                .unwrap_or((at, char_pos, used));
            delim = None;
            out.push(CodeSegment {
                byte_start: start_b,
                byte_end: chosen.0,
                char_start: start_c,
                char_end: chosen.1,
            });
            start_b = chosen.0;
            start_c = chosen.1;
            used -= chosen.2;
        }
        used += g_w;
        char_pos += g_chars;
        if g == " " {
            space = Some((at + g.len(), char_pos, used));
        } else if g.len() == 1 && is_code_break_delim(g.as_bytes()[0]) {
            delim = Some((at + g.len(), char_pos, used));
        }
    }
    out.push(CodeSegment {
        byte_start: start_b,
        byte_end: line.len(),
        char_start: start_c,
        char_end: char_pos,
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_map() -> MdTextMap {
        let mut map = MdTextMap {
            plain: "hello world\nsecond line".to_owned(),
            ..MdTextMap::default()
        };
        // 第 0 行："hello " (0..6) + "world" (6..11)
        let l0 = map.begin_line();
        let mut s0 = 0;
        for (b, x) in [
            (0, 0.0),
            (1, 10.0),
            (2, 20.0),
            (3, 30.0),
            (4, 40.0),
            (5, 50.0),
            (6, 60.0),
        ] {
            map.x_stops.push((b, x));
        }
        map.runs.push(MdHitRun {
            rect: Rect::new(0.0, 0.0, 60.0, 20.0),
            bytes: 0..6,
            stops: s0..map.x_stops.len(),
            line_id: l0,
        });
        s0 = map.x_stops.len();
        for (b, x) in [
            (6, 60.0),
            (7, 70.0),
            (8, 80.0),
            (9, 90.0),
            (10, 100.0),
            (11, 110.0),
        ] {
            map.x_stops.push((b, x));
        }
        map.runs.push(MdHitRun {
            rect: Rect::new(60.0, 0.0, 50.0, 20.0),
            bytes: 6..11,
            stops: s0..map.x_stops.len(),
            line_id: l0,
        });
        // 第 1 行："second line" (12..23)
        let l1 = map.begin_line();
        let s1 = map.x_stops.len();
        for (i, b) in (12..=23).enumerate() {
            map.x_stops.push((b, i as f32 * 10.0));
        }
        map.runs.push(MdHitRun {
            rect: Rect::new(0.0, 24.0, 110.0, 20.0),
            bytes: 12..23,
            stops: s1..map.x_stops.len(),
            line_id: l1,
        });
        map
    }

    #[test]
    fn table_hit_uses_the_cell_under_the_pointer() {
        let mut map = sample_map();
        map.runs[1].line_id = 2;
        assert_eq!(map.hit_test(86.0, 10.0), Some(9));
        assert_eq!(map.hit_test(115.0, 10.0), Some(11));
    }

    #[test]
    fn text_map_hit_word_line_and_selection_rects() {
        let map = sample_map();
        assert_eq!(map.hit_test(24.0, 10.0), Some(2));
        assert_eq!(map.hit_test(86.0, 10.0), Some(9));
        assert_eq!(map.hit_test(5.0, 50.0), Some(12));
        assert!(map.point_over_text(30.0, 10.0));
        assert!(!map.point_over_text(200.0, 10.0));

        assert_eq!(map.word_range(2), 0..5);
        assert_eq!(map.word_range(8), 6..11);
        assert_eq!(map.line_range(2), 0..11);
        assert_eq!(map.line_range(15), 12..23);

        // 同一视觉行跨 run 选区会合并成一个矩形。
        let rects = map.selection_rects(2..9);
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0], Rect::new(20.0, 0.0, 70.0, 20.0));

        // 跨两行返回两个矩形，且 range_top 指向第一行顶部。
        let rects = map.selection_rects(6..18);
        assert_eq!(rects.len(), 2);
        assert_eq!(map.range_top(14..18), Some(24.0));
    }

    #[test]
    fn line_heights_scale_with_font_size() {
        assert_eq!(Look::Compact.line(13.0), 20.0);
        assert_eq!(Look::Chat.line(13.0), 22.0);
        assert!(Look::Chat.line(18.0) > Look::Chat.line(13.0));
        assert!(Look::Compact.line(18.0) > Look::Compact.line(13.0));
    }

    #[test]
    fn link_color_meets_wcag_aa_on_all_builtin_palettes() {
        for palette in [&DARK, &LIGHT, &EMBER, &MIDNIGHT] {
            let fg = link_color(palette);
            let inline_bg = blend_over(
                palette.text.alpha(if palette.dark { 0.09 } else { 0.055 }),
                palette.editor_bg,
            );
            assert!(
                contrast(fg, palette.editor_bg) >= 4.5,
                "editor_bg contrast failed: {}",
                contrast(fg, palette.editor_bg)
            );
            assert!(
                contrast(fg, inline_bg) >= 4.5,
                "inline_bg contrast failed: {}",
                contrast(fg, inline_bg)
            );
        }
    }

    #[test]
    fn clean_preserves_image_alt_text() {
        let mut inline = Inline {
            text: format!("see {IMAGE_MARK} and {IMAGE_MARK}"),
            ..Default::default()
        };
        inline.images.push(winc_preview::markdown::Image {
            alt: "diagram".into(),
            ..Default::default()
        });
        inline.images.push(winc_preview::markdown::Image {
            alt: String::new(),
            ..Default::default()
        });
        let clean = Clean::new(&inline);
        assert!(clean.text.contains("[diagram]"));
        assert!(clean.text.contains(&format!("[{}]", t!("agents-chat-image-alt"))));
    }

    fn with_test_frame<R>(f: impl FnOnce(&App, &mut Frame<'_>) -> R) -> R {
        let app = App::for_test(winc_editor::Editor::default(), winc_config::Config::default());
        let mut renderer = cpui_render::Renderer::offscreen(800.0, 600.0, 1.0, Color::hex(0))
            .unwrap()
            .with_threads(1);
        renderer.set_font_system(app.fonts());
        let mut f = Some(f);
        let mut out = None;
        renderer.draw(|frame| {
            if let Some(f) = f.take() {
                out = Some(f(&app, frame));
            }
        });
        out.unwrap()
    }

    fn build_bench_workloads() -> (Markdown, Markdown, Markdown, Markdown, String) {
        // 1. long_code_ascii: fenced js block with 20 lines x ~1,500 ASCII chars
        let ascii_chunk = "const result = fetchData('/api/v1/items/filter?limit=50&offset=0&sort=updated_at', { headers: { accept: 'application/json' } }).then(res => res.data.map(item => item.name)).join(', '); ";
        let ascii_line = ascii_chunk.repeat(9);
        let mut ascii_code = String::from("```js\n");
        for i in 0..20 {
            ascii_code.push_str(&format!("// row {i} "));
            ascii_code.push_str(&ascii_line[..1490.min(ascii_line.len())]);
            ascii_code.push('\n');
        }
        ascii_code.push_str("```\n");
        let doc_ascii = winc_preview::markdown::parse(&ascii_code);

        // 2. long_code_unicode: fenced rust block with 20 lines x ~400 chars mixing CJK, emoji ZWJ, combining marks
        let uni_chunk = "let msg = \"中文日志消息 👨‍👩‍👧‍👦 🚀 cafe\u{0301} 路径=/usr/local/share/数据\"; ";
        let uni_line = uni_chunk.repeat(7);
        let mut uni_code = String::from("```rust\n");
        for i in 0..20 {
            uni_code.push_str(&format!("let line_{i} = "));
            let mut take_end = 0;
            for (count, (idx, ch)) in uni_line.char_indices().enumerate() {
                if count >= 380 {
                    break;
                }
                take_end = idx + ch.len_utf8();
            }
            uni_code.push_str(&uni_line[..take_end]);
            uni_code.push_str(";\n");
        }
        uni_code.push_str("```\n");
        let doc_uni = winc_preview::markdown::parse(&uni_code);

        // 3. long_prose_urls: ~4,000 chars mixing CJK, English, inline code, links, and a 1,000-char unbroken URL
        let long_url = format!(
            "https://example.com/very/long/path/{}",
            "segment-alpha-0123456789/".repeat(40)
        );
        let prose_para = format!(
            "{}See [`load_config_from_path()`](https://example.com/api/config) and `serde_json::from_str` in {long_url} for details. {}",
            "这是一段用于基准测试的长段落，包含中文标点（逗号、句号）与 English words, inline `code_pill_value`, and [reference link](https://example.com/spec). ".repeat(12),
            "结尾补充中文说明，测试跨行折行与标点避头尾。".repeat(15),
        );
        let doc_prose = winc_preview::markdown::parse(&prose_para);

        // 4. wide_table_narrow: 6-column x 24-row markdown table at room = 300.0
        let mut table_md = String::from(
            "| ID | 状态 | 模块 | 耗时 | 链接 | 说明 |\n| :--- | :---: | :--- | ---: | :--- | :--- |\n",
        );
        for r in 0..24 {
            table_md.push_str(&format!(
                "| {r} | OK | `core/mod_{r}` | {}ms | [doc](https://example.com/{r}) | 中文描述文本与长标识符 `long_identifier_name_{r}` 混排测试 |\n",
                r * 7 + 12
            ));
        }
        let doc_table = winc_preview::markdown::parse(&table_md);

        // 5. plain_long_lines: 10 long lines x ~1,000 chars mixing CJK and long URLs
        let plain_unit = "用户输入的中文长文本与长链接 https://example.org/assets/bundle/very-long-module-name-with-hash-1234567890.js ";
        let plain_line = plain_unit.repeat(10);
        let mut plain_text = String::new();
        for i in 0..10 {
            if i > 0 {
                plain_text.push('\n');
            }
            plain_text.push_str(&format!("L{i}: "));
            plain_text.push_str(&plain_line);
        }

        (doc_ascii, doc_uni, doc_prose, doc_table, plain_text)
    }

    #[test]
    #[ignore = "synthetic benchmark; run explicitly with --ignored --nocapture"]
    fn bench_synthetic_markdown_layout() {
        use std::time::Instant;

        let (doc_ascii, doc_uni, doc_prose, doc_table, plain_text) = build_bench_workloads();
        let cases: Vec<(&str, f32, Option<&Markdown>, Option<&str>)> = vec![
            ("long_code_ascii", 520.0, Some(&doc_ascii), None),
            ("long_code_unicode", 420.0, Some(&doc_uni), None),
            ("long_prose_urls", 480.0, Some(&doc_prose), None),
            ("wide_table_narrow", 300.0, Some(&doc_table), None),
            ("plain_long_lines", 420.0, None, Some(plain_text.as_str())),
        ];

        with_test_frame(|app, frame| {
            println!("=== SYNTHETIC MARKDOWN LAYOUT BENCH (1 warmup + 7 runs) ===");
            println!(
                "{:<20} {:>10} {:>10} {:>10} {:>8} {:>8} {:>8}",
                "case", "median_ms", "mean_ms", "height", "items", "plain", "codes"
            );
            for (name, room, doc, plain) in cases {
                let run_once = |frame: &mut Frame<'_>| -> CachedMdLayout {
                    if let Some(d) = doc {
                        layout_document(app, frame, room, d, Look::Chat)
                    } else {
                        layout_plain(app, frame, room, plain.unwrap())
                    }
                };
                // 1 warmup
                let _ = run_once(frame);
                let mut times_ms = Vec::with_capacity(7);
                let mut last = None;
                for _ in 0..7 {
                    let t0 = Instant::now();
                    let layout = run_once(frame);
                    let dt = t0.elapsed().as_secs_f64() * 1000.0;
                    times_ms.push(dt);
                    last = Some(layout);
                }
                times_ms.sort_by(f64::total_cmp);
                let median = times_ms[times_ms.len() / 2];
                let mean = times_ms.iter().sum::<f64>() / times_ms.len() as f64;
                let last = last.unwrap();
                println!(
                    "{:<20} {:>10.3} {:>10.3} {:>10.1} {:>8} {:>8} {:>8}",
                    name,
                    median,
                    mean,
                    last.height,
                    last.items.len(),
                    last.plain_text().len(),
                    last.codes.len()
                );
            }
        });
    }

    #[test]
    fn chat_code_block_gutter_header_truncation_and_copy_preserved() {
        let raw_code = "fn greet() {\n    println!(\"hello\");\n}";
        let md = format!("```rust\n{raw_code}\n```");
        let doc = winc_preview::markdown::parse(&md);

        with_test_frame(|app, frame| {
            let layout = layout_document(app, frame, 360.0, &doc, Look::Chat);
            assert_eq!(layout.codes.len(), 1);
            assert_eq!(layout.codes[0].1, raw_code);
            let has_gutter_line = layout.items.iter().any(|i| {
                matches!(
                    i,
                    MdItem::Rect {
                        fill: MdFill::CodeGutterLine,
                        ..
                    }
                )
            });
            assert!(has_gutter_line, "multi-line chat code should emit gutter divider");
            let has_line_num = layout.items.iter().any(|i| {
                matches!(
                    i,
                    MdItem::Text {
                        tone: MdTone::Subtle,
                        text,
                        ..
                    } if text == "1"
                )
            });
            assert!(has_line_num, "multi-line chat code should render line numbers");
            assert!(!layout.plain_text().starts_with("1\n"));
            assert!(!layout.plain_text().contains("Rust"));
            assert!(layout.plain_text().contains("fn greet()"));

            // 单行代码块、数学块、窄屏代码块不显示行号栏。
            let single = winc_preview::markdown::parse("```rust\nlet x = 1;\n```");
            let single_l = layout_document(app, frame, 360.0, &single, Look::Chat);
            assert!(!single_l.items.iter().any(|i| matches!(
                i,
                MdItem::Rect {
                    fill: MdFill::CodeGutterLine,
                    ..
                }
            )));

            let math = winc_preview::markdown::parse("$$\na = 1\nb = 2\n$$");
            let math_l = layout_document(app, frame, 360.0, &math, Look::Chat);
            assert!(!math_l.items.iter().any(|i| matches!(
                i,
                MdItem::Rect {
                    fill: MdFill::CodeGutterLine,
                    ..
                }
            )));

            let narrow_l = layout_document(app, frame, 200.0, &doc, Look::Chat);
            assert!(!narrow_l.items.iter().any(|i| matches!(
                i,
                MdItem::Rect {
                    fill: MdFill::CodeGutterLine,
                    ..
                }
            )));

            // 超长语言标签须在复制按钮前截断。
            let long_lang = "a".repeat(80);
            let long_md = format!("```{long_lang}\nlet x = 1;\n```");
            let long_doc = winc_preview::markdown::parse(&long_md);
            let long_l = layout_document(app, frame, 220.0, &long_doc, Look::Chat);
            let header_text = long_l.items.iter().find_map(|i| match i {
                MdItem::Text {
                    tone: MdTone::Muted,
                    text,
                    ..
                } => Some(text.as_str()),
                _ => None,
            });
            let header_text = header_text.expect("header label should exist");
            assert!(header_text.ends_with('…'), "expected truncated header: {header_text}");
            assert!(header_text.len() < long_lang.len());
        });
    }

    #[test]
    fn chat_code_wrap_preserves_unicode_graphemes_and_selection() {
        let zwj = "👨‍👩‍👧‍👦";
        let flag = "🇨🇳";
        let combining = "e\u{0301}";
        let raw = format!(
            "let text = \"{zwj}中文{flag}cafe{combining}path/to/very/long/resource/file.rs\";\nlet ascii = \"{}\";",
            "alpha_beta_gamma_delta_".repeat(8)
        );
        let md = format!("```rust\n{raw}\n```");
        let doc = winc_preview::markdown::parse(&md);

        with_test_frame(|app, frame| {
            let layout = layout_document(app, frame, 260.0, &doc, Look::Chat);
            assert_eq!(layout.codes[0].1, raw);
            let plain = layout.plain_text();
            assert!(plain.contains(zwj));
            assert!(plain.contains(flag));
            assert!(plain.contains(combining));
            // 任何单个 MdItem::Text 都不应把完整字素簇拆开。
            let code_items: String = layout
                .items
                .iter()
                .filter_map(|i| match i {
                    MdItem::Text {
                        tone: MdTone::Primary | MdTone::Token(_),
                        text,
                        ..
                    } => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            assert!(code_items.contains(zwj));
            assert!(code_items.contains(flag));
            assert!(code_items.contains(combining));

            let hit = layout.hit_test(80.0, CODE_HEADER + 16.0);
            assert!(hit.is_some());
            let start = plain.find(zwj).unwrap();
            let rects = layout.selection_rects(start..start + zwj.len());
            assert!(!rects.is_empty());
        });
    }

    #[test]
    fn chat_narrow_table_distributes_columns_without_overflow_or_crushing_short_cols() {
        let md = "| ID | OK | 模块名称 | 耗时 | 链接 | 详细说明 |\n\
                  | --- | --- | --- | --- | --- | --- |\n\
                  | 1 | yes | `markdown_layout` | 12ms | [doc](https://example.com) | 窄屏下多列宽表格排版与折行验证 |\n\
                  | 2 | ok | `agents_chat` | 8ms | [ref](https://example.com/2) | 短列不应被压缩到单字符宽度 |";
        let doc = winc_preview::markdown::parse(md);

        with_test_frame(|app, frame| {
            for room in [260.0, 300.0] {
                let layout = layout_document(app, frame, room, &doc, Look::Chat);
                let col_divs = layout
                    .items
                    .iter()
                    .filter(|i| {
                        matches!(
                            i,
                            MdItem::Rect {
                                fill: MdFill::TableColLine,
                                ..
                            }
                        )
                    })
                    .count();
                assert_eq!(col_divs, 5, "6-column chat table should emit 5 vertical dividers");
                for item in &layout.items {
                    if let MdItem::Rect { rect, .. } | MdItem::Border(rect, ..) = item {
                        assert!(
                            rect.right() <= room + 0.5,
                            "table item overflowed room {room}: {rect:?}"
                        );
                    }
                }
                assert!(layout.plain_text().contains("markdown_layout"));
                assert!(layout.plain_text().contains("窄屏下多列宽表格排版与折行验证"));
                // 跨列命中测试应能落到靠右单元格。
                assert!(layout.hit_test(room - 20.0, 60.0).is_some());
            }
        });
    }

    #[test]
    fn chat_nested_lists_and_quotes_keep_guides_and_symmetric_padding() {
        let md = "- 一级\n  - 二级\n    - 三级\n- [x] 完成\n- [ ] 待办\n\n\
                  > 引用内嵌代码块\n>\n> ```rust\n> fn f() {\n>     let x = 1;\n> }\n> ```\n\n\
                  > [!NOTE]\n> 提示块内嵌代码\n>\n> ```\n> line 1\n> line 2\n> ```\n\n\
                  > 外层引用\n> > 内层嵌套引用文本在窄屏下也不应越界。";
        let doc = winc_preview::markdown::parse(md);

        with_test_frame(|app, frame| {
            let room = 260.0;
            let layout = layout_document(app, frame, room, &doc, Look::Chat);
            let guides = layout
                .items
                .iter()
                .filter(|i| {
                    matches!(
                        i,
                        MdItem::Rect {
                            fill: MdFill::ListGuide,
                            ..
                        }
                    )
                })
                .count();
            assert!(guides >= 2, "expected nesting guide rails for 3-level list, got {guides}");
            let nested_quotes = layout
                .items
                .iter()
                .filter(|i| {
                    matches!(
                        i,
                        MdItem::Rect {
                            fill: MdFill::NestedQuoteBg,
                            ..
                        }
                    )
                })
                .count();
            assert!(nested_quotes >= 1, "expected nested quote background");
            assert!(!layout.plain_text().contains('•'));
            assert!(!layout.plain_text().contains('◦'));
            assert!(!layout.plain_text().contains('▪'));
            assert!(layout.plain_text().contains("一级"));
            assert!(layout.plain_text().contains("内层嵌套引用文本"));
            for item in &layout.items {
                if let MdItem::Rect { rect, .. } | MdItem::Border(rect, ..) = item {
                    assert!(
                        rect.right() <= room + 0.5,
                        "quote/list item overflowed room {room}: {rect:?}"
                    );
                }
            }

            // 引用块与提示块以代码块结尾时，上下内边距应保持对称。
            let quote_only = winc_preview::markdown::parse("> ```\n> a\n> b\n> ```");
            let ql = layout_document(app, frame, 320.0, &quote_only, Look::Chat);
            let card = ql
                .items
                .iter()
                .find_map(|i| match i {
                    MdItem::Rect {
                        rect,
                        fill: MdFill::QuoteBg,
                        ..
                    } => Some(*rect),
                    _ => None,
                })
                .expect("quote card");
            let inner_code = ql
                .items
                .iter()
                .find_map(|i| match i {
                    MdItem::Rect {
                        rect,
                        fill: MdFill::GroupBg,
                        ..
                    } => Some(*rect),
                    _ => None,
                })
                .expect("inner code rect");
            let bottom_pad = card.bottom() - inner_code.bottom();
            assert!(
                (bottom_pad - 9.0).abs() < 1.5,
                "expected symmetric quote bottom pad ~9.0, got {bottom_pad}"
            );
        });
    }

    #[test]
    fn unicode_prose_and_plain_wrap_never_splits_graphemes() {
        let zwj = "👨‍👩‍👧‍👦";
        let flag = "🇨🇳";
        let combining = "e\u{0301}";
        let sample = format!(
            "测试{zwj}与国旗{flag}以及组合字符cafe{combining}，标点避头尾（逗号、句号）在窄宽度下折行。"
        );
        let doc = winc_preview::markdown::parse(&sample);

        with_test_frame(|app, frame| {
            let doc_l = layout_document(app, frame, 70.0, &doc, Look::Chat);
            let plain_l = layout_plain(app, frame, 70.0, &sample);

            for (label, layout) in [("doc", &doc_l), ("plain", &plain_l)] {
                let mut joined = String::new();
                for item in &layout.items {
                    if let MdItem::Text { text, .. } = item {
                        assert!(
                            !text.contains('\u{200d}') || text.contains(zwj),
                            "{label} split ZWJ emoji across lines: {text:?}"
                        );
                        joined.push_str(text);
                    }
                }
                assert!(
                    joined.contains(zwj) && joined.contains(flag) && joined.contains(combining),
                    "{label} lost Unicode grapheme: {joined:?}"
                );
                assert!(layout.plain_text().contains(zwj));
                assert!(layout.plain_text().contains(flag));
                assert!(layout.plain_text().contains(combining));
            }
        });
    }

    #[test]
    fn compact_look_preserves_original_structure() {
        let md = "> quote\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\n```rust\nlet a = 1;\nlet b = 2;\n```";
        let doc = winc_preview::markdown::parse(md);

        with_test_frame(|app, frame| {
            let room = 360.0;
            let layout = layout_document(app, frame, room, &doc, Look::Compact);
            assert!(layout.codes.is_empty(), "Compact should not emit copy headers");
            assert!(!layout.items.iter().any(|i| matches!(
                i,
                MdItem::Rect {
                    fill: MdFill::CodeHeader
                        | MdFill::CodeGutterLine
                        | MdFill::QuoteBg
                        | MdFill::TableColLine
                        | MdFill::ListGuide,
                    ..
                }
            )));
            assert!(layout.items.iter().any(|i| matches!(
                i,
                MdItem::Rect {
                    fill: MdFill::AccentBar,
                    ..
                }
            )));
            let full_width_table_bg = layout.items.iter().any(|i| matches!(
                i,
                MdItem::Rect {
                    rect,
                    fill: MdFill::GroupBg,
                    ..
                } if (rect.w - room).abs() < 0.5
            ));
            assert!(full_width_table_bg, "Compact table GroupBg should span full room");
        });
    }

    #[test]
    fn synthetic_long_lines_avoid_clipping_and_preserve_copy_and_selection() {
        let (doc_ascii, doc_uni, doc_prose, doc_table, plain_text) = build_bench_workloads();
        with_test_frame(|app, frame| {
            let cases: [(&str, f32, Option<&Markdown>, Option<&str>); 5] = [
                ("long_code_ascii", 520.0, Some(&doc_ascii), None),
                ("long_code_unicode", 420.0, Some(&doc_uni), None),
                ("long_prose_urls", 480.0, Some(&doc_prose), None),
                ("wide_table_narrow", 300.0, Some(&doc_table), None),
                ("plain_long_lines", 420.0, None, Some(plain_text.as_str())),
            ];
            for (name, room, doc, plain) in cases {
                let layout = if let Some(d) = doc {
                    layout_document(app, frame, room, d, Look::Chat)
                } else {
                    layout_plain(app, frame, room, plain.unwrap())
                };
                assert!(
                    layout.width <= room + 0.5,
                    "{name}: layout.width {} exceeded room {room}",
                    layout.width
                );
                for item in &layout.items {
                    if let MdItem::Rect { rect, .. } | MdItem::Border(rect, ..) = item {
                        assert!(
                            rect.right() <= room + 0.5,
                            "{name}: background/border overflowed room {room}: {rect:?}"
                        );
                    }
                }
                for run in &layout.text_map.runs {
                    assert!(
                        run.rect.right() <= room + 4.0,
                        "{name}: text run clipped/overflowed room {room}: {:?}",
                        run.rect
                    );
                }
                if let Some(d) = doc
                    && matches!(name, "long_code_ascii" | "long_code_unicode")
                    && let Some(Block::Code { text, .. }) = d.blocks.first()
                {
                    assert_eq!(layout.codes.len(), 1, "{name}: expected 1 copyable code block");
                    assert_eq!(
                        &layout.codes[0].1, text,
                        "{name}: copied code diverged from source block"
                    );
                }
                let txt = layout.plain_text();
                assert!(!txt.is_empty(), "{name}: plain_text should not be empty");
                let head_end = clamp_char_boundary(txt, 12.min(txt.len()));
                if head_end > 0 {
                    assert!(!layout.selection_rects(0..head_end).is_empty());
                }
                let mid = clamp_char_boundary(txt, txt.len() / 2);
                let mid_end = clamp_char_boundary(txt, (mid + 12).min(txt.len()));
                if mid < mid_end {
                    assert!(!layout.selection_rects(mid..mid_end).is_empty());
                }
                let tail_start = clamp_char_boundary(txt, txt.len().saturating_sub(16));
                if tail_start < txt.len() {
                    assert!(!layout.selection_rects(tail_start..txt.len()).is_empty());
                }
                assert!(layout.hit_test(room * 0.5, layout.height * 0.5).is_some());
            }
        });
    }

    #[test]
    fn line_range_at_wrapped_line_start_selects_current_line() {
        // 构造紧邻折行：l0 = 0..10, l1 = 10..20, l2 = 21..26 + 26..31。
        let mut map = MdTextMap {
            plain: "0123456789abcdefghij\nhelloWORLD".to_owned(),
            ..MdTextMap::default()
        };
        let push_unit = |map: &mut MdTextMap, bytes: Range<usize>, y: f32, x0: f32, line_id: usize| {
            let stop_start = map.x_stops.len();
            let mut x = x0;
            map.x_stops.push((bytes.start, x));
            for b in bytes.clone() {
                x += 8.0;
                map.x_stops.push((b + 1, x));
            }
            let stop_end = map.x_stops.len();
            map.runs.push(MdHitRun {
                rect: Rect::new(x0, y, x - x0, 20.0),
                bytes,
                stops: stop_start..stop_end,
                line_id,
            });
        };
        let l0 = map.begin_line();
        push_unit(&mut map, 0..10, 0.0, 0.0, l0);
        let l1 = map.begin_line();
        push_unit(&mut map, 10..20, 22.0, 0.0, l1);
        let l2 = map.begin_line();
        push_unit(&mut map, 21..26, 44.0, 0.0, l2);
        push_unit(&mut map, 26..31, 44.0, 40.0, l2);

        assert_eq!(map.line_range(0), 0..10);
        assert_eq!(map.line_range(9), 0..10);
        assert_eq!(map.line_range(10), 10..20);
        assert_eq!(map.line_range(20), 10..20);
        assert_eq!(map.line_range(21), 21..31);
        assert_eq!(map.line_range(26), 21..31);
        assert_eq!(map.line_range(31), 21..31);

        // 真实排版：相邻两行首尾对称（ASCII 长 URL + Unicode ZWJ/组合字符）与末行。
        let ascii_url = format!("https://example.com/{}", "a".repeat(120));
        let unicode_run = "中文👨‍👩‍👧‍👦cafe\u{0301}".repeat(10);
        with_test_frame(|app, frame| {
            for (kind, sample) in [("ascii", ascii_url.as_str()), ("unicode", unicode_run.as_str())]
            {
                let doc = winc_preview::markdown::parse(sample);
                let plain_l = layout_plain(app, frame, 160.0, sample);
                let doc_l = layout_document(app, frame, 160.0, &doc, Look::Chat);
                for (label, layout) in [("plain", &plain_l), ("doc", &doc_l)] {
                    let runs = &layout.text_map.runs;
                    assert!(runs.len() >= 2, "{kind}/{label}: expected wrapped lines");
                    let r0 = &runs[0];
                    let r1 = &runs[1];
                    assert_ne!(r0.line_id, r1.line_id, "{kind}/{label}: expected distinct visual lines");
                    assert_eq!(r1.bytes.start, r0.bytes.end, "{kind}/{label}: runs should be contiguous");

                    // 上一行末字右半边：byte == boundary，但 line_id 须归属上一行。
                    let end_hit = layout
                        .hit_test_line(r0.rect.right() - 0.5, r0.rect.y + r0.rect.h * 0.5)
                        .expect("hit on previous line end right half");
                    assert_eq!(end_hit.byte, r0.bytes.end, "{kind}/{label}: end right-half byte");
                    assert_eq!(end_hit.line_id, r0.line_id, "{kind}/{label}: end right-half line_id");
                    assert_eq!(
                        layout.visual_line_range(end_hit.line_id),
                        Some(r0.bytes.clone()),
                        "{kind}/{label}: right half of line 0 end must select line 0"
                    );

                    // 下一行首字左半边：byte == boundary，但 line_id 须归属下一行。
                    let start_hit = layout
                        .hit_test_line(r1.rect.x + 0.5, r1.rect.y + r1.rect.h * 0.5)
                        .expect("hit on next line start left half");
                    assert_eq!(start_hit.byte, r1.bytes.start, "{kind}/{label}: start left-half byte");
                    assert_eq!(start_hit.line_id, r1.line_id, "{kind}/{label}: start left-half line_id");
                    assert_eq!(
                        layout.visual_line_range(start_hit.line_id),
                        Some(r1.bytes.clone()),
                        "{kind}/{label}: left half of line 1 start must select line 1"
                    );

                    // 末行末字右半边：须命中末行并选中完整末行。
                    let last = runs.last().unwrap();
                    let last_hit = layout
                        .hit_test_line(last.rect.right() - 0.5, last.rect.y + last.rect.h * 0.5)
                        .expect("hit on last line end right half");
                    assert_eq!(last_hit.byte, last.bytes.end, "{kind}/{label}: last line end byte");
                    assert_eq!(last_hit.line_id, last.line_id, "{kind}/{label}: last line end line_id");
                    assert_eq!(
                        layout.visual_line_range(last_hit.line_id),
                        layout.text_map.line_range_by_id(last.line_id),
                        "{kind}/{label}: last line right half must select full last line"
                    );
                }
            }
        });
    }

    #[test]
    fn wrap_measured_long_ascii_scales_linearly_without_rescanning_tail() {
        use std::time::Instant;

        let make_measured = |n: usize| -> (String, MeasuredLine) {
            let text = "a".repeat(n);
            let raw_advances = vec![8.0_f32; n];
            let raw_prefix = build_prefix(&raw_advances);
            let measured = MeasuredLine {
                char_bytes: Vec::new(),
                raw_advances,
                raw_prefix,
                wrap_prefix: None,
                code_spans: Vec::new(),
            };
            (text, measured)
        };
        let bench_n = |n: usize, width: f32| -> f64 {
            let (text, measured) = make_measured(n);
            // 先验证字节连续性与宽度上界。
            let lines = wrap_measured(&text, &measured, width);
            let mut cursor = 0usize;
            for (br, cr) in &lines {
                assert_eq!(br.start, cursor);
                assert_eq!(br.len(), cr.len());
                assert!(
                    measured.wrap_prefix_slice()[cr.end] - measured.wrap_prefix_slice()[cr.start]
                        <= width + 0.01
                );
                cursor = br.end;
            }
            assert_eq!(cursor, n);

            let mut samples = Vec::with_capacity(5);
            for _ in 0..5 {
                let t0 = Instant::now();
                let out = wrap_measured(&text, &measured, width);
                let dt = t0.elapsed().as_secs_f64() * 1000.0;
                assert_eq!(out.len(), lines.len());
                samples.push(dt);
            }
            samples.sort_by(f64::total_cmp);
            samples[samples.len() / 2]
        };

        let width = 120.0;
        let t1 = bench_n(4_000, width);
        let t2 = bench_n(32_000, width);
        let ratio = t2 / t1.max(0.001);
        assert!(
            ratio < 24.0,
            "long ASCII wrap scaled non-linearly: t(4k)={t1:.3}ms t(32k)={t2:.3}ms ratio={ratio:.2}x"
        );
        assert!(
            t2 < 50.0,
            "long ASCII wrap too slow in debug build: t(32k)={t2:.3}ms"
        );
    }
}
