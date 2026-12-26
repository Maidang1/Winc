//! 插件详情中的 Markdown：排版只保留当前显示的一份。

use std::sync::Arc;

use cpui_render::{Frame, Rect};
use winc_preview::markdown::Markdown;

use crate::app::App;
use crate::view::markdown_layout::{Look, draw_layout, layout_document};

/// 在 `(x, y)` 处以宽度 `room` 绘制已解析的 Markdown 文档，返回绘制完成后的底部 `y` 坐标。
pub(super) fn draw_markdown_cached(
    app: &mut App,
    frame: &mut Frame<'_>,
    x: f32,
    y: f32,
    room: f32,
    doc: &Arc<Markdown>,
    clip: Rect,
) -> f32 {
    if room < 24.0 {
        return y;
    }
    let doc_key = Arc::as_ptr(doc) as usize;
    let hit = (app.settings.plugin_md_layout.as_ref())
        .is_some_and(|c| c.doc_key == doc_key && c.fits(room, app.fonts.ui));
    if !hit {
        app.settings.plugin_md_layout = Some(layout_document(app, frame, room, doc, Look::Compact));
    }
    let Some(cached) = app.settings.plugin_md_layout.as_ref() else {
        return y;
    };
    draw_layout(app, frame, (x, y), cached, clip);
    y + cached.height
}
