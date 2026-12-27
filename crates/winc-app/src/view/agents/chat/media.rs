//! 文件卡只显示消息中已有的路径，标注面板只显示用户点选后解码的图片。
use std::path::Path;

use super::*;
use crate::app::agents::chat::media::MediaPart;

const CARD: f32 = 52.;
const RED: Color = Color::hex(0xf4_3f43);

pub(super) fn cards_height(view: &mut ChatView, index: usize) -> f32 {
    view.media.prepare(&view.rows[index].item) as f32 * CARD
}

pub(super) fn draw_cards(
    app: &mut App,
    frame: &mut Frame<'_>,
    at: Rect,
    list: Rect,
    paint: &Paint<'_>,
    view: &ChatView,
    index: usize,
) {
    if !winc_agent::tree::is_local(paint.address) || app.is_remote_window() {
        return;
    }
    let key = row_key(view, index);
    let cards = view.media.cards(key);
    let p = &paint.palette;
    let font = Font::ui(app.fonts.ui_small);
    for (n, file) in cards.iter().enumerate() {
        let tile = Rect::new(at.x, at.y + 6. + n as f32 * CARD, at.w.min(480.), CARD - 6.);
        let clip = tile.intersect(list);
        if clip.h <= 0. {
            continue;
        }
        let path = Path::new(&file.path);
        let image = winc_preview::image::is_image(path);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&file.path);
        let hovered = button(
            app,
            clip,
            paint.target(ChatPart::Media(MediaPart::Open(key, n))),
        );
        frame.rect_clipped(
            tile,
            8.,
            if hovered {
                paint.chrome.wash2
            } else {
                paint.chrome.wash
            },
            clip,
        );
        draw_rounded_border(
            frame,
            tile,
            8.,
            if hovered { p.accent } else { paint.chrome.line },
            clip,
        );
        let left = tile.x + 34.;
        let width = (tile.right() - left - if image { 38. } else { 10. }).max(0.);
        crate::view::draw_file_icon(frame, app, (tile.x + 9., center(tile).1), name, clip);
        let title = truncate_text(frame, font, name, width);
        let detail = truncate_text(frame, font, &file.path, width);
        ui_text_small(
            frame,
            app,
            left,
            Rect::new(left, tile.y + 3., width, 20.),
            &title,
            p.text,
            clip,
        );
        ui_text_small(
            frame,
            app,
            left,
            Rect::new(left, tile.y + 22., width, 20.),
            &detail,
            p.text_muted,
            clip,
        );
        if image {
            pencil(
                app,
                frame,
                Rect::new(tile.right() - 31., tile.y + 10., 26., 26.),
                clip,
                paint,
                MediaPart::MarkFile(key, n),
            );
        }
    }
}

pub(super) fn annotate_button(
    app: &mut App,
    frame: &mut Frame<'_>,
    tile: Rect,
    clip: Rect,
    paint: &Paint<'_>,
    index: usize,
) {
    if app.local_chat_media(paint.address) {
        pencil(
            app,
            frame,
            Rect::new(tile.x + 1., tile.bottom() - 21., 20., 20.),
            clip,
            paint,
            MediaPart::MarkAttachment(index),
        );
    }
}

fn pencil(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    clip: Rect,
    paint: &Paint<'_>,
    part: MediaPart,
) {
    let hovered = button(
        app,
        rect.intersect(clip),
        paint.target(ChatPart::Media(part)),
    );
    frame.rect_clipped(rect, 6., paint.palette.editor_bg.alpha(0.92), clip);
    icons::pencil(
        frame,
        center(rect),
        if hovered {
            paint.palette.accent
        } else {
            paint.palette.text
        },
        clip,
    );
}

fn control(
    app: &mut App,
    frame: &mut Frame<'_>,
    rect: Rect,
    paint: &Paint<'_>,
    label: &str,
    action: Option<MediaPart>,
) {
    let p = &paint.palette;
    let clip = rect.intersect(app.layout.editor);
    let hovered = action.is_some_and(|part| button(app, clip, paint.target(ChatPart::Media(part))));
    frame.rect_clipped(
        rect,
        6.,
        if hovered {
            paint.chrome.wash2
        } else {
            paint.chrome.wash
        },
        clip,
    );
    let font = Font::ui(app.fonts.ui_small);
    let x = rect.x + ((rect.w - frame.measure(font, label)) / 2.).max(0.);
    ui_text_small(
        frame,
        app,
        x,
        rect,
        label,
        if action.is_some() {
            p.accent
        } else {
            p.text_dim
        },
        clip,
    );
}

/// 预留输入框上方的空间，不覆盖消息或拦截列表内的选择。
pub(super) fn draw_editor(
    app: &mut App,
    frame: &mut Frame<'_>,
    column: Rect,
    paint: &Paint<'_>,
    view: &mut ChatView,
    mut top: f32,
) -> f32 {
    view.media.local = app.local_chat_media(paint.address);
    if app.agents.chat.speech.playing() {
        top -= 32.;
        control(
            app,
            frame,
            Rect::new(column.x, top, column.w.min(118.), 26.),
            paint,
            t!("agents-media-stop"),
            Some(MediaPart::Stop),
        );
    }
    if !view.media.local || !view.media.annotating() {
        return top;
    }
    let p = &paint.palette;
    let y = top - 32.;
    let w = (column.w / 3. - 3.).min(76.);
    let canvas = view.media.canvas();
    let can_undo = canvas
        .as_ref()
        .is_some_and(|c| c.first.is_some() || !c.boxes.is_empty());
    let can_apply = canvas
        .as_ref()
        .is_some_and(|c| c.first.is_none() && !c.boxes.is_empty());
    for (i, (label, action)) in [
        (
            t!("agents-media-apply"),
            can_apply.then_some(MediaPart::Apply),
        ),
        (t!("agents-media-undo"), can_undo.then_some(MediaPart::Undo)),
        (t!("agents-media-cancel"), Some(MediaPart::Cancel)),
    ]
    .into_iter()
    .enumerate()
    {
        control(
            app,
            frame,
            Rect::new(column.right() - w - (w + 3.) * i as f32, y, w, 26.),
            paint,
            label,
            action,
        );
    }
    let hint = match &canvas {
        None => t!("agents-media-working"),
        Some(c) if c.first.is_some() => t!("agents-media-second"),
        Some(_) => t!("agents-media-first"),
    };
    let bar = Rect::new(column.x, y - 24., column.w, 24.);
    let text = truncate_text(frame, Font::ui(app.fonts.ui_small), hint, column.w);
    ui_text_small(
        frame,
        app,
        column.x,
        bar,
        &text,
        p.text_muted,
        bar.intersect(column),
    );
    let Some(canvas) = canvas else {
        return bar.y;
    };
    let height = ((bar.y - column.y - 12.) * 0.8).clamp(0., 400.);
    if height < 1. {
        canvas.bounds = Rect::default();
        return bar.y;
    }
    let pixels = &canvas.pixels;
    let scale = (column.w / pixels.width as f32).min(height / pixels.height as f32);
    let (dw, dh) = (
        (pixels.width as f32 * scale).max(1.),
        (pixels.height as f32 * scale).max(1.),
    );
    let dest = Rect::new(column.x + (column.w - dw) / 2., bar.y - dh, dw, dh);
    canvas.bounds = dest;
    button(app, dest, paint.target(ChatPart::Media(MediaPart::Point)));
    frame.rect_clipped(
        Rect::new(column.x, dest.y, column.w, dh),
        6.,
        paint.chrome.wash,
        column,
    );
    frame.within(dest, |frame| {
        frame.pixels_scaled(dest, pixels.width, pixels.height, &pixels.rgba, dest)
    });
    for &((a, b), (c, d)) in &canvas.boxes {
        let rect = Rect::new(
            dest.x + a.min(c) * dw,
            dest.y + b.min(d) * dh,
            (a - c).abs() * dw,
            (b - d).abs() * dh,
        );
        draw_rounded_border(frame, rect, 0., RED, dest);
        if rect.w > 3. && rect.h > 3. {
            draw_rounded_border(frame, rect.inset(1., 1.), 0., RED, dest);
        }
    }
    if let Some((x, y)) = canvas.first {
        frame.rect_clipped(
            Rect::new(dest.x + x * dw - 4., dest.y + y * dh - 4., 8., 8.),
            4.,
            RED,
            dest,
        );
    }
    dest.y - 6.
}
