//! 对话区划词选区、多条引用卡片、Markdown `> ` 编解码以及引用点击回跳定位。

use std::ops::Range;
use std::time::{Duration, Instant};

use cpui_render::Rect;

use crate::field::TextField;

/// 单条消息最多挂载多少条引用卡片。
pub(crate) const MAX_CITES: usize = 8;
/// 点击引用卡片跳回原消息后高亮闪烁持续时间。
pub(crate) const FLASH_DURATION: Duration = Duration::from_millis(1600);
/// 点击消息底部「回复」按钮时自动摘录的最大字符数。
pub(crate) const REPLY_EXCERPT_CHARS: usize = 240;
/// 引用前后上下文窗口（字符数），用于同一消息内重复文本消歧。
const CONTEXT_CHARS: usize = 32;

/// 被引用消息的角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CiteRole {
    User,
    Assistant,
}

/// 输入框上方挂载的一条引用卡片。
#[derive(Debug, Clone)]
pub(crate) struct ChatCite {
    /// 窗口内递增序号。
    pub(crate) id: u64,
    /// 被引用的原文片段。
    pub(crate) text: String,
    /// 选区前最多 32 个字符，用于重复片段消歧。
    pub(crate) prefix: String,
    /// 选区后最多 32 个字符，用于重复片段消歧。
    pub(crate) suffix: String,
    /// 规范化后在源消息中第几次出现（从 0 开始）。
    pub(crate) occ: usize,
    /// 用户针对这段引用填写的独立批注（单行，可选）。
    pub(crate) note: TextField,
}

/// 划词选择的模式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelectMode {
    Char,
    Word(Range<usize>),
    Line(Range<usize>),
}

/// 消息列表中的当前划词选区。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChatSelection {
    /// 所在消息的键（`Arc::as_ptr`）。
    pub(crate) row_key: usize,
    /// 所在消息的行号。
    pub(crate) row_index: usize,
    /// 所在消息的角色。
    pub(crate) role: CiteRole,
    /// 选区锚点（`CachedMdLayout::plain_text()` 中的 UTF-8 字节偏移）。
    pub(crate) anchor: usize,
    /// 选区活动端（同上）。
    pub(crate) head: usize,
    /// 选择模式（按字符/词/行）。
    pub(crate) mode: SelectMode,
}

impl ChatSelection {
    /// 返回规范化后的字节范围 `start..end`。
    pub(crate) fn range(&self) -> Range<usize> {
        let (a, b) = (self.anchor.min(self.head), self.anchor.max(self.head));
        match &self.mode {
            SelectMode::Char => a..b,
            SelectMode::Word(base) | SelectMode::Line(base) => a.min(base.start)..b.max(base.end),
        }
    }

    /// 选区是否为空。
    pub(crate) fn is_empty(&self) -> bool {
        let range = self.range();
        range.start >= range.end
    }
}

/// 点击引用卡片跳回原消息后的高亮闪烁状态。
#[derive(Debug, Clone)]
pub(crate) struct CiteFlash {
    pub(crate) row_key: usize,
    pub(crate) range: Range<usize>,
    pub(crate) started: Instant,
}

impl CiteFlash {
    /// 计算 `now` 时刻的高亮强度 `0.0..=1.0`。
    pub(crate) fn alpha(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= FLASH_DURATION {
            return 0.0;
        }
        let t = elapsed.as_secs_f32() / FLASH_DURATION.as_secs_f32();
        // 前 25% 保持高亮，之后平滑淡出。
        if t < 0.25 {
            1.0
        } else {
            (1.0 - (t - 0.25) / 0.75).powi(2)
        }
    }
}

/// 绘制一帧后记录的可见消息正文几何，用于鼠标命中测试与浮动引用条定位。
#[derive(Debug, Clone, Copy)]
pub(crate) struct PaintedRow {
    pub(crate) index: usize,
    pub(crate) row_key: usize,
    /// 该文本排版结果所在的缓存键（用户消息拆分出引用卡片后正文排版单独存在 `body_layouts` 中）。
    pub(crate) is_body_layout: bool,
    pub(crate) role: CiteRole,
    pub(crate) origin: (f32, f32),
    pub(crate) clip: Rect,
}

/// 从源消息的纯文本与选区字节范围构造一条引用。
pub(crate) fn make_cite_from_range(
    id: u64,
    full_plain: &str,
    range: Range<usize>,
) -> Option<ChatCite> {
    let start = clamp_char_boundary(full_plain, range.start);
    let end = clamp_char_boundary(full_plain, range.end);
    if start >= end {
        return None;
    }
    let slice = &full_plain[start..end];
    let trimmed = slice.trim();
    if trimmed.is_empty() {
        return None;
    }
    let leading_ws = slice.len() - slice.trim_start().len();
    let trailing_ws = slice.len() - slice.trim_end().len();
    let real_start = start + leading_ws;
    let real_end = end.saturating_sub(trailing_ws);

    let prefix = tail_chars(&full_plain[..real_start], CONTEXT_CHARS);
    let suffix = head_chars(&full_plain[real_end..], CONTEXT_CHARS);
    let occ = count_occurrences_before(full_plain, trimmed, real_start);

    Some(ChatCite {
        id,
        text: trimmed.to_owned(),
        prefix,
        suffix,
        occ,
        note: TextField::default(),
    })
}

/// 从整条消息构造引用（消息底部的「回复」按钮调用）。
///
/// 对用户消息自动去掉前导 `> ` 引用块，避免出现多层嵌套套娃。
pub(crate) fn make_cite_from_message(id: u64, role: CiteRole, text: &str) -> Option<ChatCite> {
    let source = match role {
        CiteRole::User => {
            let (_, body) = split_user_cites(text);
            body
        }
        CiteRole::Assistant => text.to_owned(),
    };
    let clean = source.trim();
    if clean.is_empty() {
        return None;
    }
    let mut excerpt: String = clean.chars().take(REPLY_EXCERPT_CHARS).collect();
    if clean.chars().count() > REPLY_EXCERPT_CHARS {
        excerpt.push('…');
    }
    Some(ChatCite {
        id,
        text: excerpt,
        prefix: String::new(),
        suffix: String::new(),
        occ: 0,
        note: TextField::default(),
    })
}

/// 将待发送引用卡片与用户正文拼装成 Markdown blockquote 格式。
///
/// 格式与 Alma `hdcCitesSend` / `hdcQuoteInto` 对齐：每条引用每行加 `> `（空行写 `>`），
/// 若有独立批注则紧跟空行后写出批注；多条之间以 `\n\n` 分隔；最后接 `body`。
pub(crate) fn format_cites_and_body(cites: &[ChatCite], body: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for cite in cites {
        let quoted_text = cite.text.trim();
        if quoted_text.is_empty() {
            continue;
        }
        let block = quoted_text
            .lines()
            .map(|line| {
                if line.is_empty() {
                    ">".to_owned()
                } else {
                    format!("> {line}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        let note = cite.note.text().trim();
        if note.is_empty() {
            parts.push(block);
        } else {
            parts.push(format!("{block}\n\n{note}"));
        }
    }
    let body = body.trim();
    if !body.is_empty() {
        parts.push(body.to_owned());
    }
    parts.join("\n\n")
}

/// 输入框的批注是单行，允许两个引用块之间有一行批注。
/// 一旦进入普通段落或代码块就不再提取引用，避免把正文里的 Markdown 当作卡片。
pub(crate) fn split_user_cites(raw: &str) -> (Vec<String>, String) {
    let (raw, _) = winc_agent::board::split_board_context(raw);
    let mut quotes = Vec::new();
    let mut notes = Vec::new();
    let mut rest = raw.trim_start();
    while rest.starts_with('>') {
        let mut block = Vec::new();
        while let Some(line) = rest.strip_prefix('>') {
            let (line, tail) = line.split_once('\n').unwrap_or((line, ""));
            block.push(
                line.strip_prefix(' ')
                    .unwrap_or(line)
                    .trim_end_matches('\r'),
            );
            rest = tail;
        }
        let quote = block.join("\n");
        if !quote.trim().is_empty() {
            quotes.push(quote.trim().to_owned());
        }
        rest = rest.trim_start();
        if !rest.starts_with('>') {
            if let Some((note, next)) = rest.split_once('\n')
                && next.trim_start_matches('\r').starts_with('\n')
                && next.trim_start().starts_with('>')
                && !note.starts_with("```")
                && !note.starts_with("~~~")
            {
                notes.push(note.trim_end());
                rest = next.trim_start();
            } else {
                break;
            }
        }
    }
    if quotes.is_empty() || (notes.is_empty() && rest.is_empty()) {
        return (Vec::new(), raw.to_owned());
    }
    if !rest.is_empty() {
        notes.push(rest.trim_end());
    }
    (quotes, notes.join("\n\n"))
}

/// 在目标消息的纯文本 `plain` 中定位被引用片段的字节范围。
///
/// 策略：
/// 1. 精确子串匹配（多处命中时优先 `prefix` / `suffix` 匹配，次选第 `occ` 次）；
/// 2. 去掉尾部 `…` 省略号后做空白折叠归一化匹配（兼容 Markdown 折叠空白及摘录截断）。
pub(crate) fn locate_cite_in_plain(
    plain: &str,
    quote: &str,
    prefix: &str,
    suffix: &str,
    occ: usize,
) -> Option<Range<usize>> {
    let needle = quote.trim().trim_end_matches('…').trim();
    if needle.is_empty() || plain.is_empty() {
        return None;
    }

    let exact_hits: Vec<usize> = match_positions(plain, needle);
    if !exact_hits.is_empty() {
        let chosen = pick_hit(plain, needle.len(), &exact_hits, prefix, suffix, occ);
        return Some(chosen..chosen + needle.len());
    }

    // 空白折叠归一化匹配并映射回原字节偏移。
    let (norm_plain, norm_map) = normalize_ws_with_map(plain);
    let norm_needle = normalize_ws(needle);
    if norm_needle.is_empty() {
        return None;
    }
    let norm_hits: Vec<usize> = match_positions(&norm_plain, &norm_needle);
    if norm_hits.is_empty() {
        return None;
    }
    let norm_pos = if norm_hits.len() == 1 {
        norm_hits[0]
    } else {
        norm_hits.get(occ).copied().unwrap_or(norm_hits[0])
    };
    let start = *norm_map.get(norm_pos)?;
    let end_idx = norm_pos + norm_needle.len();
    let end = if end_idx < norm_map.len() {
        norm_map[end_idx]
    } else {
        plain.len()
    };
    (start < end).then_some(start..end)
}

fn match_positions(haystack: &str, needle: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    let mut from = 0;
    while let Some(pos) = haystack[from..].find(needle) {
        let at = from + pos;
        hits.push(at);
        let step = haystack[at..].chars().next().map_or(1, char::len_utf8);
        from = at + step;
    }
    hits
}

fn pick_hit(
    plain: &str,
    len: usize,
    hits: &[usize],
    prefix: &str,
    suffix: &str,
    occ: usize,
) -> usize {
    if hits.len() == 1 {
        return hits[0];
    }
    if !prefix.is_empty() || !suffix.is_empty() {
        let best = hits
            .iter()
            .copied()
            .max_by_key(|&at| {
                let mut score = 0usize;
                if !prefix.is_empty() && plain[..at].ends_with(prefix) {
                    score += 2;
                }
                if !suffix.is_empty() && plain[at + len..].starts_with(suffix) {
                    score += 2;
                }
                score
            })
            .unwrap_or(hits[0]);
        let has_score = (!prefix.is_empty() && plain[..best].ends_with(prefix))
            || (!suffix.is_empty() && plain[best + len..].starts_with(suffix));
        if has_score {
            return best;
        }
    }
    hits.get(occ).copied().unwrap_or(hits[0])
}

fn count_occurrences_before(plain: &str, needle: &str, at: usize) -> usize {
    if needle.is_empty() {
        return 0;
    }
    match_positions(&plain[..at.min(plain.len())], needle).len()
}

fn normalize_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out.trim_end().to_owned()
}

fn normalize_ws_with_map(text: &str) -> (String, Vec<usize>) {
    let mut out = String::with_capacity(text.len());
    let mut map = Vec::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        if c.is_whitespace() {
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
                map.push(i);
            }
        } else {
            let mut buf = [0u8; 4];
            let encoded = c.encode_utf8(&mut buf);
            for _ in 0..encoded.len() {
                map.push(i);
            }
            out.push_str(encoded);
        }
    }
    let trimmed = out.trim_end().len();
    out.truncate(trimmed);
    map.truncate(trimmed);
    (out, map)
}

fn head_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn tail_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(max)).collect()
}

fn clamp_char_boundary(text: &str, byte: usize) -> usize {
    let mut b = byte.min(text.len());
    while b > 0 && !text.is_char_boundary(b) {
        b -= 1;
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cite(id: u64, text: &str, note: &str) -> ChatCite {
        let mut field = TextField::default();
        field.set_text(note);
        ChatCite {
            id,
            text: text.to_owned(),
            prefix: String::new(),
            suffix: String::new(),
            occ: 0,
            note: field,
        }
    }

    #[test]
    fn format_cites_handles_multiline_notes_and_body() {
        let c1 = cite(1, "第一行\n\n第三行", "这里改一下");
        let c2 = cite(2, "foo()", "");
        let formatted = format_cites_and_body(&[c1, c2], "整体也看看");
        assert_eq!(
            formatted,
            "> 第一行\n>\n> 第三行\n\n这里改一下\n\n> foo()\n\n整体也看看"
        );
    }

    #[test]
    fn annotated_cites_roundtrip_and_preserve_body() {
        for n in [1, 3, 4, MAX_CITES] {
            let cards: Vec<_> = (0..n)
                .map(|i| cite(i as u64, &format!("引用{i}"), &format!("批注{i}")))
                .collect();
            let (quotes, body) = split_user_cites(&format_cites_and_body(&cards, "请检查"));
            assert_eq!(quotes.len(), n);
            for (i, quote) in quotes.iter().enumerate() {
                assert_eq!(quote, &format!("引用{i}"));
                assert!(body.contains(&format!("批注{i}")));
            }
            assert!(body.ends_with("请检查"));
        }
        let (quotes, body) = split_user_cites("> first\n\nintro\nmore\n\n> internal");
        assert_eq!(quotes, ["first"]);
        assert_eq!(body, "intro\nmore\n\n> internal");
    }

    #[test]
    fn split_user_cites_extracts_leading_blockquotes_and_keeps_quote_only_messages() {
        let (quotes, body) = split_user_cites("> 第一段\n> 第二行\n\n> 第二段\n\n请解释这两点");
        assert_eq!(quotes, vec!["第一段\n第二行", "第二段"]);
        assert_eq!(body, "请解释这两点");

        let (quotes, body) = split_user_cites("> 只有引用没有正文");
        assert!(quotes.is_empty());
        assert_eq!(body, "> 只有引用没有正文");

        let (quotes, body) = split_user_cites("普通消息\n> 内部引用");
        assert!(quotes.is_empty());
        assert_eq!(body, "普通消息\n> 内部引用");
    }

    #[test]
    fn make_cite_from_message_strips_existing_quotes_and_truncates() {
        let c = make_cite_from_message(1, CiteRole::User, "> 旧引用\n\n新问题").unwrap();
        assert_eq!(c.text, "新问题");

        let long = "a".repeat(REPLY_EXCERPT_CHARS + 10);
        let c = make_cite_from_message(2, CiteRole::Assistant, &long).unwrap();
        assert!(c.text.ends_with('…'));
        assert_eq!(c.text.chars().count(), REPLY_EXCERPT_CHARS + 1);
    }

    #[test]
    fn locate_cite_disambiguates_and_normalizes_whitespace() {
        let plain = "alpha beta\ngamma beta delta";
        let c = make_cite_from_range(1, plain, 17..21).unwrap();
        assert_eq!(c.occ, 1);
        assert_eq!(
            locate_cite_in_plain(plain, &c.text, &c.prefix, &c.suffix, c.occ),
            Some(17..21)
        );
        // 空白折叠 + 省略号截断也能匹配回原文区间。
        let found = locate_cite_in_plain(plain, "beta   gamma…", "", "", 0);
        assert_eq!(found, Some(6..16));
    }
}
