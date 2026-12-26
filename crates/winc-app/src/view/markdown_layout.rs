//! 解析好的 [`Markdown`] 的内联排版与绘制，供插件详情和会话的聊天视图使用。
//!
//! 折行和表格列宽只在文档、可用宽度或字号变化时测量一次，结果由调用方缓存；滚动、悬停和过渡
//! 时按可见范围直接绘制。

use std::ops::Range;

use cpui_render::{Color, Font, FontWeight, Frame, Rect};
use winc_preview::markdown::{Block, IMAGE_MARK, Inline, Markdown, Style};
use winc_syntax::TokenKind;

use super::ui_baseline;
use crate::app::App;
use winc_theme::*;

/// 行内代码底色左右多出的宽度。
const CODE_PAD: f32 = 4.0;
/// 聊天视图中代码块标题行的高度。
pub(crate) const CODE_HEADER: f32 = 30.0;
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
    /// 正文行高。
    pub(crate) fn line(self) -> f32 {
        match self {
            Self::Compact => 20.0,
            Self::Chat => 22.0,
        }
    }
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
    items: Vec<MdItem>,
}

#[derive(Debug, Clone, Copy)]
enum MdTone {
    Primary,
    Muted,
    Dim,
    Link,
    Token(TokenKind),
}

#[derive(Debug, Clone, Copy)]
enum MdFill {
    GroupBg,
    Hover,
    Separator,
    AccentBar,
    /// 删除线。
    Strike,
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
    Border(Rect, f32),
}

impl CachedMdLayout {
    /// 是否就是按可用宽度 `room`、字号 `font` 排的。
    pub(crate) fn fits(&self, room: f32, font: f32) -> bool {
        self.room == room_key(room) && self.font_bits == font.to_bits()
    }
}

fn room_key(room: f32) -> u32 {
    room.round().max(0.0) as u32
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
    };
    let mut height = layouter.blocks(0.0, 0.0, room, &doc.blocks, true);
    let (items, codes) = (layouter.out, layouter.codes);
    // 聊天视图自己安排各项的间距，去掉最后一段之后的空白。
    if look == Look::Chat {
        height = (items.iter())
            .map(|item| match item {
                MdItem::Text { rect, .. } | MdItem::Rect { rect, .. } | MdItem::Border(rect, _) => {
                    rect.bottom()
                }
            })
            .fold(0.0, f32::max);
    }
    CachedMdLayout {
        doc_key: std::ptr::from_ref(doc) as usize,
        room: room_key(room),
        font_bits: app.fonts.ui.to_bits(),
        height,
        width: room,
        codes,
        items,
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
    let line_h = Look::Chat.line();
    let mut items = Vec::new();
    let (mut y, mut width) = (0.0, 0.0_f32);
    for line in text.lines() {
        let line = line.replace('\t', "    ");
        for part in winc_layout::wrap_text(&line, room, |s| frame.measure(font, s)) {
            width = width.max(frame.measure(font, part));
            items.push(MdItem::Text {
                rect: Rect::new(0.0, y, room, line_h),
                font,
                baseline: Some(size),
                tone: MdTone::Primary,
                text: part.to_owned(),
            });
            y += line_h;
        }
        if line.is_empty() {
            y += line_h;
        }
    }
    CachedMdLayout {
        doc_key: 0,
        room: room_key(room),
        font_bits: size.to_bits(),
        height: y,
        width: width.ceil().min(room),
        codes: Vec::new(),
        items,
    }
}

/// 把排好的版画在 `(x, y)` 处，只画 `clip` 里看得见的部分。
pub(crate) fn draw_layout(
    app: &App,
    frame: &mut Frame<'_>,
    (x, y): (f32, f32),
    cached: &CachedMdLayout,
    clip: Rect,
) {
    let p = &*app.palette;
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
                    MdFill::Hover => p.hover,
                    MdFill::Separator => p.separator,
                    MdFill::AccentBar => p.accent.alpha(0.45),
                    MdFill::Strike => p.text_muted,
                };
                frame.rect_clipped(rect, *radius, color, clip);
            }
            MdItem::Border(rect, radius) => {
                let rect = at(rect);
                if !hidden(rect) {
                    super::agents::draw_rounded_border(frame, rect, *radius, p.separator, clip);
                }
            }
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
                    MdTone::Dim => p.text_dim,
                    MdTone::Link => p.accent,
                    MdTone::Token(kind) => p.token(*kind),
                };
                let baseline = match baseline {
                    Some(size) => ui_baseline(app, rect, *size),
                    None => rect.y + (rect.h + font.size * 0.72) / 2.0,
                };
                frame.text(*font, (rect.x, baseline), text, color, clip);
            }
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

/// 整理过的行内文字：去掉图片占位符、合并多余空白，保留硬换行。
struct Clean {
    text: String,
    /// 每段的字节范围和样式。
    runs: Vec<(Range<usize>, Style)>,
}

impl Clean {
    fn new(inline: &Inline) -> Self {
        let mut clean = Self {
            text: String::new(),
            runs: Vec::new(),
        };
        let mut start = 0;
        for run in &inline.runs {
            clean.push(&inline.text[start..run.end], run.style);
            start = run.end;
        }
        clean.push(&inline.text[start..], Style::default());
        let kept = clean.text.trim_end().len();
        clean.text.truncate(kept);
        for (range, _) in &mut clean.runs {
            range.end = range.end.min(kept);
        }
        clean.runs.retain(|(range, _)| !range.is_empty());
        clean
    }

    fn push(&mut self, part: &str, style: Style) {
        let from = self.text.len();
        for c in part.chars().filter(|&c| c != IMAGE_MARK) {
            if c != '\n' && c.is_whitespace() {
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

    /// `range` 的宽度，行内代码的两端各多出 [`CODE_PAD`]。
    fn width(&self, frame: &mut Frame<'_>, look: TextLook, range: Range<usize>) -> f32 {
        let first = self.runs.partition_point(|(run, _)| run.end <= range.start);
        (self.runs[first..].iter())
            .take_while(|(run, _)| run.start < range.end)
            .map(|(run, style)| {
                let part = run.start.max(range.start)..run.end.min(range.end);
                let mut w = frame.measure(run_font(look, *style), &self.text[part.clone()]);
                if style.has(Style::CODE) {
                    w += CODE_PAD * f32::from(u8::from(part.start == run.start));
                    w += CODE_PAD * f32::from(u8::from(part.end == run.end));
                }
                w
            })
            .sum()
    }
}

fn run_font(look: TextLook, style: Style) -> Font {
    let font = if style.has(Style::CODE) {
        Font::mono((look.size - 1.0).max(10.0))
    } else {
        Font::ui(look.size)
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
}

impl Layouter<'_, '_> {
    fn body(&self) -> TextLook {
        TextLook {
            size: self.app.fonts.ui,
            weight: FontWeight::NORMAL,
            tone: MdTone::Primary,
            line: self.look.line(),
        }
    }

    /// 从 `(x, y)` 起按宽度 `room` 折行排一段文字，返回下沿；没有文字时返回 `None`。
    fn inline(
        &mut self,
        (x, y): (f32, f32),
        room: f32,
        inline: &Inline,
        look: TextLook,
    ) -> Option<f32> {
        let clean = Clean::new(inline);
        if clean.text.is_empty() {
            return None;
        }
        let mut y = y;
        let mut from = 0;
        for part in clean.text.split('\n') {
            let lines = winc_layout::wrap_ranges(
                part,
                room,
                |r| clean.width(self.frame, look, from + r.start..from + r.end),
                |r| from + r.start..from + r.end,
            );
            for line in lines {
                self.line(&clean, (x, y), line, look);
                y += look.line;
            }
            from += part.len() + 1;
        }
        Some(y)
    }

    fn line(&mut self, clean: &Clean, (mut x, y): (f32, f32), line: Range<usize>, look: TextLook) {
        for (run, style) in &clean.runs {
            let part = run.start.max(line.start)..run.end.min(line.end);
            if part.is_empty() {
                continue;
            }
            let w = clean.width(self.frame, look, part.clone());
            let mut text_x = x;
            if style.has(Style::CODE) {
                let h = (look.size + 5.0).round();
                self.out.push(MdItem::Rect {
                    rect: Rect::new(x, y + (look.line - h) / 2.0, w, h),
                    radius: [4.0; 4],
                    fill: MdFill::Hover,
                });
                if part.start == run.start {
                    text_x += CODE_PAD;
                }
            }
            self.out.push(MdItem::Text {
                rect: Rect::new(text_x, y, w, look.line),
                font: run_font(look, *style),
                baseline: Some(look.size),
                tone: if style.link > 0 {
                    MdTone::Link
                } else {
                    look.tone
                },
                text: clean.text[part].to_owned(),
            });
            if style.has(Style::STRIKE) {
                self.out.push(MdItem::Rect {
                    rect: Rect::new(x, y + (look.line / 2.0).round(), w, 1.0),
                    radius: [0.0; 4],
                    fill: MdFill::Strike,
                });
            }
            x += w;
        }
    }

    fn rule(&mut self, x: f32, y: f32, room: f32) {
        self.out.push(MdItem::Rect {
            rect: Rect::new(x, y, room, 1.0),
            radius: [0.0; 4],
            fill: MdFill::Separator,
        });
    }

    fn blocks(&mut self, x: f32, mut y: f32, room: f32, blocks: &[Block], top_level: bool) -> f32 {
        let chat = self.look == Look::Chat;
        let body = self.body();
        let mut first = true;
        for block in blocks {
            match block {
                Block::Heading(level, inline) => {
                    let size = body.size
                        + match *level {
                            1 => 3.5,
                            2 => 2.0,
                            _ => 0.5,
                        };
                    let look = TextLook {
                        size,
                        weight: if chat {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        },
                        line: (size + 8.0).round(),
                        ..body
                    };
                    let before = match (first, *level) {
                        (true, _) => 0.0,
                        (_, 1 | 2) => 14.0,
                        _ => 9.0,
                    };
                    let Some(end) = self.inline((x, y + before), room, inline, look) else {
                        continue;
                    };
                    y = end;
                    if chat {
                        y += 6.0;
                    } else if *level <= 2 {
                        self.rule(x, y + 3.0, room);
                        y += 11.0;
                    } else {
                        y += 4.0;
                    }
                }
                Block::Paragraph(inline) => {
                    let Some(end) = self.inline((x, y), room, inline, body) else {
                        continue;
                    };
                    y = end
                        + match (top_level, chat) {
                            (true, true) => 10.0,
                            (true, false) => 8.0,
                            (false, _) => 4.0,
                        };
                }
                Block::Code { lang, text, .. } => y = self.code(x, y, room, lang, text),
                Block::Math(expr, _) => y = self.code(x, y, room, "", expr),
                Block::Quote(_, inner) => {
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
                Block::List(start, items) => {
                    let marker = |i: usize, task: Option<bool>| match (task, start) {
                        (Some(true), _) => "☑".to_owned(),
                        (Some(false), _) => "☐".to_owned(),
                        (None, Some(n)) => format!("{}.", n + i as u64),
                        (None, None) => "•".to_owned(),
                    };
                    let font = Font::ui(body.size);
                    // 编号位数多时加宽缩进，编号靠右对齐。
                    let widest = (items.iter().enumerate())
                        .map(|(i, item)| self.frame.measure(font, &marker(i, item.task)))
                        .fold(0.0, f32::max);
                    let indent = (widest + 10.0).max(18.0).ceil();
                    for (i, item) in items.iter().enumerate() {
                        let text = marker(i, item.task);
                        let w = self.frame.measure(font, &text);
                        self.out.push(MdItem::Text {
                            rect: Rect::new(x + indent - 7.0 - w, y, w, body.line),
                            font,
                            baseline: Some(body.size),
                            tone: MdTone::Dim,
                            text,
                        });
                        y = self.blocks(
                            x + indent,
                            y,
                            (room - indent).max(0.0),
                            &item.blocks,
                            false,
                        );
                    }
                    y += if top_level && chat { 6.0 } else { 4.0 };
                }
                Block::Table(_, rows, has_header) => {
                    if rows.is_empty() {
                        continue;
                    }
                    y = self.table(x, y, room, rows, *has_header);
                }
                Block::Rule(_) => {
                    self.rule(x, y + 6.0, room);
                    y += 16.0;
                }
                Block::Details {
                    summary, blocks, ..
                } => {
                    let muted = TextLook {
                        tone: MdTone::Muted,
                        ..body
                    };
                    if let Some(end) = self.inline((x, y), room, summary, muted) {
                        y = end + 2.0;
                    }
                    y = self.blocks(x + 10.0, y, (room - 10.0).max(0.0), blocks, false);
                }
                Block::Footnote(_, inner) => y = self.blocks(x, y, room, inner, false),
            }
            first = false;
        }
        y
    }

    fn code(&mut self, x: f32, y: f32, room: f32, lang: &str, text: &str) -> f32 {
        if text.is_empty() {
            return y;
        }
        let chat = self.look == Look::Chat;
        let (pad, line_h) = (
            if chat { 12.0 } else { 10.0 },
            if chat { 19.0 } else { 17.0 },
        );
        let font = Font::mono(self.app.fonts.ui_small.max(11.0));
        let inner_w = (room - pad * 2.0).max(0.0);
        let source = text.replace('\t', "    ");
        let language = (chat && source.len() <= HIGHLIGHT_LIMIT)
            .then(|| winc_syntax::fence(lang))
            .flatten();
        let tokens = language.map_or_else(Vec::new, |l| winc_syntax::highlight_block(l, &source));

        let top = y + 2.0;
        let header = if chat { CODE_HEADER } else { 0.0 };
        let mut line_y = top + header + if chat { 0.0 } else { pad };
        let background = self.out.len();
        for (row, line) in source.lines().enumerate() {
            let spans = tokens.get(row).map_or(&[][..], Vec::as_slice);
            for (offset, part) in wrap_code(self.frame, font, line, inner_w) {
                self.code_line(font, (x + pad, line_y), line_h, (offset, part), spans);
                line_y += line_h;
            }
        }
        let rect = Rect::new(x, top, room, line_y + pad - top);
        self.out.insert(
            background,
            MdItem::Rect {
                rect,
                radius: [if chat { 10.0 } else { RADIUS_ROW }; 4],
                fill: MdFill::GroupBg,
            },
        );
        if chat {
            let size = self.app.fonts.ui_small;
            self.out.push(MdItem::Text {
                rect: Rect::new(x + pad, top, inner_w, CODE_HEADER),
                font: Font::ui(size),
                baseline: Some(size),
                tone: MdTone::Dim,
                text: language.map_or_else(|| lang.to_owned(), |l| l.name.to_owned()),
            });
            let header = Rect::new(x, top, room, CODE_HEADER);
            self.codes.push((header, text.to_owned()));
        }
        rect.bottom() + if chat { 12.0 } else { 10.0 }
    }

    /// 排代码的一个显示行，按词法类别分段；`offset` 是它在原来那一行中的字符偏移。
    fn code_line(
        &mut self,
        font: Font,
        (mut x, y): (f32, f32),
        line_h: f32,
        (offset, part): (usize, &str),
        spans: &[winc_syntax::Token],
    ) {
        let kind_at = |col: usize| {
            let next = spans.partition_point(|s| s.end <= col);
            (spans.get(next).filter(|s| s.start <= col)).map(|s| s.kind)
        };
        let mut rest = part;
        let mut col = offset;
        while !rest.is_empty() {
            let kind = kind_at(col);
            let count = (rest.chars().enumerate())
                .take_while(|&(i, _)| kind_at(col + i) == kind)
                .count();
            let end = rest
                .char_indices()
                .nth(count)
                .map_or(rest.len(), |(i, _)| i);
            let (text, tail) = rest.split_at(end);
            let w = self.frame.measure(font, text);
            self.out.push(MdItem::Text {
                rect: Rect::new(x, y, w, line_h),
                font,
                baseline: None,
                tone: kind.map_or(MdTone::Primary, MdTone::Token),
                text: text.to_owned(),
            });
            x += w;
            col += count;
            rest = tail;
        }
    }

    fn table(&mut self, x: f32, y: f32, room: f32, rows: &[Vec<Inline>], has_header: bool) -> f32 {
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return y;
        }
        let chat = self.look == Look::Chat;
        let (pad_x, pad_y) = (if chat { 12.0 } else { 10.0 }, if chat { 7.0 } else { 6.0 });
        let radius = if chat { 10.0 } else { RADIUS_ROW };
        let cell_look = |header: bool, col: usize| TextLook {
            size: self.app.fonts.ui_small,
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
            line: if chat { 19.0 } else { 17.0 },
        };

        let mut natural = vec![56.0_f32; cols];
        let mut header_min = vec![52.0_f32; cols];
        for (r, row) in rows.iter().enumerate() {
            let header = has_header && r == 0;
            for (c, cell) in row.iter().enumerate() {
                let look = cell_look(header, c);
                let clean = Clean::new(cell);
                let w =
                    clean.width(self.frame, look, 0..clean.text.len()).ceil() + pad_x * 2.0 + 1.0;
                natural[c] = natural[c].max(w.min(room * 0.55));
                if header {
                    // 尽量保证表头单个单词不被硬截断（例如 `Program` 不会断成 `Progra\nm`）。
                    let font = run_font(look, Style::default());
                    let max_word = (clean.text.split_whitespace())
                        .map(|word| self.frame.measure(font, word) + pad_x * 2.0 + 4.0)
                        .fold(52.0_f32, f32::max);
                    header_min[c] = max_word.min(room / cols as f32);
                }
            }
        }
        if chat {
            for (w, &min) in natural.iter_mut().zip(&header_min) {
                *w = w.max(min);
            }
        }
        let total: f32 = natural.iter().sum();
        // 聊天视图中内容放得下时不拉满整行。
        let width = if chat { total.min(room) } else { room };
        let mut col_w: Vec<f32> = (natural.iter().zip(&header_min))
            .map(|(&w, &min)| ((w / total) * width).max(min))
            .collect();
        // 若满足表头最小宽后总宽略超出可用宽度，仅从最宽的列按比例扣回。
        let excess = col_w.iter().sum::<f32>() - width;
        if excess > 0.5 {
            let slack: f32 = (col_w.iter().zip(&header_min))
                .map(|(&w, &min)| (w - min).max(0.0))
                .sum();
            if slack > 0.5 {
                for (w, &min) in col_w.iter_mut().zip(&header_min) {
                    *w -= excess * ((*w - min).max(0.0) / slack);
                }
            }
        }

        let top = y + 2.0;
        let background = self.out.len();
        let mut row_y = top;
        for (r, row) in rows.iter().enumerate() {
            let header = has_header && r == 0;
            let row_start = self.out.len();
            let mut bottom = row_y + pad_y + cell_look(header, 0).line;
            let mut cell_x = x;
            for (c, cell) in row.iter().enumerate() {
                let room = (col_w[c] - pad_x * 2.0).max(16.0);
                let at = (cell_x + pad_x, row_y + pad_y);
                if let Some(end) = self.inline(at, room, cell, cell_look(header, c)) {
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
                        fill: MdFill::Hover,
                    },
                );
            } else if r > 0 {
                self.rule(x, row_y, width);
            }
            row_y += row_h;
        }
        let rect = Rect::new(x, top, width, row_y - top);
        if chat {
            self.out.push(MdItem::Border(rect, radius));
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

/// 代码的一行放不下时折行，尽量断在后半行的空格之后；返回各显示行的字符偏移和文字。
fn wrap_code<'t>(
    frame: &mut Frame<'_>,
    font: Font,
    line: &'t str,
    width: f32,
) -> Vec<(usize, &'t str)> {
    if frame.measure(font, line) <= width {
        return vec![(0, line)];
    }
    let mut out = Vec::new();
    let (mut start, mut start_col, mut used) = (0, 0, 0.0);
    // 最近一个空格之后的位置：字节偏移、字符偏移和到那里为止的宽度。
    let mut space = None;
    for (col, (at, c)) in line.char_indices().enumerate() {
        let w = frame.measure(font, c.encode_utf8(&mut [0; 4]));
        if used + w > width && at > start {
            let (end, end_col, end_w) = space
                .take()
                .filter(|&(_, _, end_w)| end_w > width / 2.0)
                .unwrap_or((at, col, used));
            out.push((start_col, &line[start..end]));
            (start, start_col, used) = (end, end_col, used - end_w);
        }
        used += w;
        if c == ' ' {
            space = Some((at + 1, col + 1, used));
        }
    }
    out.push((start_col, &line[start..]));
    out
}
