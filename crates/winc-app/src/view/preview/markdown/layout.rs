//! Markdown 预览每一帧的排版：沿用上一帧的结果、就地刷新保留的范围（[`Near`]），或重新排版。

use std::sync::Arc;

use cpui_render::{Frame, Rect};

use crate::app::App;
use crate::app::preview::markdown::LiveLeaf;
use crate::app::preview::markdown::laid::*;
use winc_layout::drawn_scroll;

use super::room_below;

/// 本帧排版的依据。
pub(super) struct LayoutInput<'a> {
    /// 解析结果。
    pub(super) parsed: &'a Arc<winc_preview::markdown::Markdown>,
    /// 排版条件。
    pub(super) key: Key,
    /// 解析结果的标识（`Arc` 的地址），见 [`Laid::source`]。
    pub(super) source: usize,
    /// 光标所在的叶子块，不能编辑时为 `None`。
    pub(super) live: Option<&'a LiveLeaf>,
    /// `live` 的标识，见 [`LiveKey`]。
    pub(super) live_key: Option<&'a LiveKey>,
    /// 需要保留排版结果的范围。
    pub(super) near: Near,
    /// 预览区域。
    pub(super) area: Rect,
    /// 内容四周的留白（逻辑像素）。
    pub(super) pad: f32,
    /// 刚读好的图片。
    pub(super) loaded: Vec<std::path::PathBuf>,
    /// 刚开合的折叠块的链接地址。
    pub(super) toggled: Option<String>,
    /// 是否刚收起或展开了标题。
    pub(super) refold: bool,
}

/// 本帧的排版结果。
pub(super) struct LayoutOutput {
    /// 排版结果。
    pub(super) laid: Laid,
    /// 重排之前光标在旧排版里的高度，见 [`old_caret`]。
    pub(super) still: Option<(usize, f32)>,
    /// 重排之前各块的绘制位置和是否滑动，见 [`Before`]。
    pub(super) before: Option<(Before, bool, bool)>,
}

/// 按 `input` 排出本帧的 Markdown 文档。
///
/// 排版条件和文字都未变时沿用上一帧的结果；视口移到保留的范围之外时就地刷新该范围
/// （[`Laid::refresh_near`]）；其余情况重新排版，内容未变的块沿用旧结果。
pub(super) fn resolve_layout(
    app: &mut App,
    frame: &mut Frame<'_>,
    input: LayoutInput<'_>,
) -> LayoutOutput {
    let LayoutInput {
        parsed,
        key,
        source,
        live,
        live_key,
        near,
        area,
        pad,
        loaded,
        toggled,
        refold,
    } = input;
    let mut still = None;
    let mut before = None;
    // 排版条件、文字和光标所在的叶子块都未变，也没有图片读好、块开合。
    let unchanged = |laid: &Laid| {
        laid.key == key
            && laid.source == source
            && laid.live.as_ref() == live_key
            && loaded.is_empty()
            && toggled.is_none()
            && !refold
    };
    let laid = match app.preview.markdown.layout.take() {
        Some(mut laid)
            if unchanged(&laid)
                && (laid.near.as_ref()).is_none_or(|kept| kept.covers(&near, area.h)) =>
        {
            if laid.pending() {
                laid.resume(app, frame, parsed);
                app.preview.markdown.catch_up.pending = laid.pending();
            }
            laid
        }
        // 只滚动或跳转到了保留的范围之外：就地刷新，选区、查找结果和光标位置保留。
        Some(mut laid) if unchanged(&laid) && !laid.pending() => {
            laid.refresh_near(app, frame, parsed, live, near);
            laid
        }
        mut old => {
            let hscroll = old.as_ref().map(|l| l.hscroll.clone()).unwrap_or_default();
            let followed = old
                .as_ref()
                .filter(|l| l.source == source && l.live.as_ref() == live_key)
                .and_then(|l| l.followed);
            // 继续上一帧未完成的排版：排版条件和文字都未变，选区、查找结果和光标位置保留。
            let resumed = old.as_ref().is_some_and(unchanged);
            // 文字变了：选区、查找用的文字作废。只是重排（宽度、图片变了）时选区留着。
            let source_changed = old.as_ref().is_none_or(|l| l.source != source);
            if source_changed {
                app.preview.markdown.selection = None;
            }
            // 拖动块放下后按新顺序排版时，各块从换序前的位置滑到新位置。解析在后台进行时，
            // 新的解析结果到达之前排版仍是旧的，过渡在按新解析结果排版的那一帧开始。
            let revision = app.editor.active().map(|doc| doc.revision);
            let slide = app.preview.markdown.drag.slide;
            let pending = slide.is_some() && slide == revision;
            let reordered = pending && source_changed;
            // 新解析尚未到达（同一份解析结果的重排）时保留标记；文档再次修改时放弃这次过渡。
            if slide.is_some() && (reordered || slide != revision) {
                app.preview.markdown.drag.slide = None;
            }
            if !resumed {
                app.preview.markdown.find_doc = None;
                let clicked = app.preview.markdown.clicked.take();
                still = old_caret(app, old.as_ref(), source, live_key, clicked);
                let slide = std::mem::take(&mut app.preview.markdown.slide) || reordered;
                // 在预览中输入了文字：各块直接到位（见 `Before::motion`），不记录各块的位置。
                let revision = app.editor.active().map(|d| d.revision);
                let typed = (old.as_ref())
                    .and_then(|l| l.live.as_ref())
                    .is_some_and(|k| Some(k.2) != revision);
                if typed && !slide && !refold && !reordered {
                    app.preview.markdown.motion = None;
                } else {
                    // 收起、展开标题、拖动块之后，各块同样滑到新位置，不只在可编辑的预览中。
                    before = old
                        .as_ref()
                        .filter(|l| l.key == key && (app.markdown_live() || refold || reordered))
                        .map(|l| (Before::of(app, l), slide, reordered));
                }
            }
            let mut measured = old
                .as_mut()
                .filter(|_| resumed)
                .map(|l| std::mem::take(&mut l.measured))
                .unwrap_or_default();
            let mut sections = match &mut old {
                Some(l) if l.sections_source == source => std::mem::take(&mut l.sections),
                _ => parsed.sections(),
            };
            // 局部键入没有改变分节和块数时也可以按原块号锚定，避免补排上方内容时光标漂移。
            let same = old.as_ref().filter(|l| {
                (l.source == source || (l.pending() && l.sections_source == source))
                    && l.blocks.len() == parsed.blocks.len()
            });
            let top = drawn_scroll(app.preview.markdown.scroll());
            // 顶边在该块里所占的比例：块的高度变了，顶边仍在同一块的相同比例处。
            let held = same.and_then(|l| {
                let (i, off) = l.place_at(top - l.pad)?;
                Some((i, off / room_below(l, i).max(1.0)))
            });
            // 初次排版没有旧坐标，按 Near 与当前累计高度决定哪些块必须立即排好。
            let mut window = same.map_or(0..0, |l| {
                l.blocks_in(top - l.pad - area.h, top + area.h * 2.0)
            });
            let deadline = app.preview.markdown.catch_up.deadline();
            // 视口上方的块高度变化后，视口内的块可能与排版前估计的不同：仍有未排的块时再排一轮。
            let mut retry = None;
            let mut laid = loop {
                let previous: Option<&Laid> = retry.as_ref().or(old.as_ref());
                let later = Later {
                    measured,
                    old: previous.map_or(&[], |l| &l.blocks),
                    window: window.clone(),
                    deadline,
                };
                let reuse = previous.filter(|l| l.key == key);
                let invalid = |e: &BlockEntry| {
                    (!loaded.is_empty() && e.block.uses_any(&loaded))
                        || toggled.as_deref().is_some_and(|url| e.block.links_to(url))
                };
                let mut filtered;
                let reuse = match reuse {
                    Some(l) if retry.is_none() && (!loaded.is_empty() || toggled.is_some()) => {
                        filtered = l.fresh();
                        filtered.retain(|e| !invalid(e));
                        (&filtered[..], &[][..])
                    }
                    Some(l) => (&l.blocks[..], &l.stale[..]),
                    None => (&[][..], &[][..]),
                };
                let mut laid = lay_out(
                    app,
                    frame,
                    parsed,
                    key,
                    source,
                    sections,
                    live,
                    reuse,
                    later,
                    near.clone(),
                );
                let y = held.map_or(top - pad, |(i, share)| {
                    laid.tops[i] + share.min(1.0) * room_below(&laid, i)
                });
                let seen = laid.blocks_in(y, y + area.h);
                let waits = |i: usize| {
                    laid.blocks[i].block.is_shed() || laid.stale.get(i).copied().unwrap_or(false)
                };
                if window == seen || !seen.clone().any(waits) {
                    break laid;
                }
                window = seen;
                measured = std::mem::take(&mut laid.measured);
                sections = std::mem::take(&mut laid.sections);
                retry = Some(laid);
            };
            // 分帧排版、图片加载完成、收起或展开标题后，视口顶边所在块的屏幕位置不变。
            let anchored =
                same.is_some_and(Laid::pending) || laid.pending() || !loaded.is_empty() || refold;
            if let Some((i, share)) = held.filter(|_| anchored) {
                let y = laid.tops[i] + share.min(1.0) * room_below(&laid, i) + pad;
                app.preview.markdown.set_scroll(y);
                still = None;
            }
            if let Some(prev) = same.filter(|l| l.pending() && !source_changed) {
                // 提示块标题等生成的文字会改变字符偏移，按块内位置恢复选区和拖选起点。
                let offset = |at| {
                    if at >= prev.chars {
                        return laid.chars;
                    }
                    let i = prev.starts.partition_point(|&s| s <= at).saturating_sub(1);
                    laid.starts[i] + (at - prev.starts[i]).min(laid.blocks[i].block.chars)
                };
                let restore = |(a, b)| (offset(a), offset(b));
                let md = &mut app.preview.markdown;
                md.selection = md.selection.map(restore);
                md.drag_unit = md.drag_unit.map(|(count, range)| (count, restore(range)));
                if md.find_doc.is_some()
                    && prev
                        .blocks
                        .iter()
                        .zip(&laid.blocks)
                        .any(|(a, b)| a.block.text != b.block.text)
                {
                    md.find_doc = None;
                }
            }
            app.preview.markdown.catch_up.pending = laid.pending();
            // 释放了要画的项的块不再使用排版缓存，缓存只保留其余的块用到的条目。
            if laid.blocks.len() > SHED_BLOCKS {
                let used = laid.blocks.iter().map(|entry| &*entry.block.memo);
                app.preview.markdown.memo.keep_only(used);
            }
            laid.hscroll = hscroll;
            laid.followed = followed;
            laid
        }
    };
    LayoutOutput {
        laid,
        still,
        before,
    }
}
