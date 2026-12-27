//! 回复里的本地文件、图片画框和本地朗读。排版时只分析文本，不探测文件系统。

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Weak, mpsc};
use std::time::{Duration, Instant};

use winc_agent::transcript::ChatItem;
use winc_i18n::t;
use winc_preview::image::{self, Pixels};

use super::composer::{ChatAttachment, MAX_ATTACHMENTS};
use super::{App, ChatView, MenuTarget, Rect, parse_local_chat_link};
use crate::app::NoticeKind;
use crate::app::editor::clipboard::ClipImage;
use crate::app::terminal::local_paste;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum MediaPart {
    Open(usize, usize),
    MarkFile(usize, usize),
    MarkAttachment(usize),
    Point,
    Undo,
    Apply,
    Cancel,
    Speak(usize),
    Stop,
}

pub(crate) struct Card {
    pub(crate) path: String,
    url: String,
}

fn local_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    !winc_backend::is_remote(path)
        && !text.contains("://")
        && !text.starts_with("//")
        && !text.starts_with(r"\\")
}

fn card(token: &str, explicit: bool) -> Option<Card> {
    if token.len() > 1024 || (token.contains("://") && !token.starts_with("file:///")) {
        return None;
    }
    let (path, _) = parse_local_chat_link(token)?;
    let file = Path::new(&path);
    if !local_path(file)
        || path.contains([':', '?', '#', '\\'])
        || path.chars().any(char::is_control)
        || path.starts_with('~')
        || path.split('/').any(|p| p.starts_with('.') && p != ".")
        || !explicit && !path.contains('/')
    {
        return None;
    }
    let ext = file.extension()?.to_str()?;
    if ext.len() > 12
        || !ext.bytes().all(|b| b.is_ascii_alphanumeric())
        || matches!(
            ext.to_ascii_lowercase().as_str(),
            "pem" | "key" | "p12" | "pfx" | "env"
        )
    {
        return None;
    }
    Some(Card {
        path,
        url: token.to_owned(),
    })
}

/// 只处理显式 Markdown 链接、反引号和带目录的路径。跳过示例代码。
fn extract_cards(text: &str) -> Vec<Card> {
    let mut cards = Vec::new();
    let mut fenced = false;
    for line in text.lines() {
        if line.trim_start().starts_with("```") || line.trim_start().starts_with("~~~") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            continue;
        }
        let mut rest = line.trim();
        while !rest.is_empty() {
            let (token, next, explicit) = if let Some((file, tail)) =
                rest.strip_prefix('`').and_then(|s| s.split_once('`'))
            {
                (file, tail, true)
            } else if let Some((file, tail)) =
                rest.strip_prefix("](").and_then(|s| s.split_once(')'))
            {
                (file.trim_matches(['<', '>']), tail, true)
            } else {
                let end = rest
                    .find(|c: char| c.is_whitespace() || "`]，。；：、（）".contains(c))
                    .unwrap_or(rest.len());
                if end == 0 {
                    rest = &rest[rest.chars().next().unwrap().len_utf8()..];
                    continue;
                }
                (
                    rest[..end]
                        .trim_matches(['(', ')', ',', ';', '"', '\''])
                        .trim_end_matches('.'),
                    &rest[end..],
                    false,
                )
            };
            rest = next.trim_start();
            if let Some(card) = card(token, explicit)
                && !cards.iter().any(|c: &Card| c.path == card.path)
            {
                cards.push(card);
                if cards.len() == 6 {
                    return cards;
                }
            }
        }
    }
    cards
}

#[derive(Default)]
pub(crate) struct ChatMedia {
    pub(crate) local: bool,
    cards: HashMap<usize, (Weak<ChatItem>, Vec<Card>)>,
    edit: Option<Edit>,
}

impl ChatMedia {
    pub(crate) fn annotating(&self) -> bool {
        self.edit.is_some()
    }

    pub(crate) fn canvas(&mut self) -> Option<&mut Canvas> {
        match &mut self.edit.as_mut()?.stage {
            Stage::Ready(canvas) => Some(canvas),
            _ => None,
        }
    }

    pub(crate) fn prepare(&mut self, item: &Arc<ChatItem>) -> usize {
        if !self.local {
            return 0;
        }
        let ChatItem::Assistant(text) = &**item else {
            return 0;
        };
        if self.cards.len() > 640 {
            self.cards.retain(|_, (item, _)| item.strong_count() > 0);
        }
        self.cards
            .entry(Arc::as_ptr(item) as usize)
            .or_insert_with(|| (Arc::downgrade(item), extract_cards(text)))
            .1
            .len()
    }

    pub(crate) fn cards(&self, key: usize) -> &[Card] {
        if !self.local {
            return &[];
        }
        self.cards.get(&key).map_or(&[], |(_, cards)| cards)
    }
}

type Point = (f32, f32);
pub(crate) struct Canvas {
    pub(crate) pixels: Pixels,
    pub(crate) bounds: Rect,
    pub(crate) first: Option<Point>,
    pub(crate) boxes: Vec<(Point, Point)>,
}

impl Canvas {
    fn point(&mut self, (x, y): Point) {
        let r = self.bounds;
        if r.w <= 0. || r.h <= 0. || !r.contains(x, y) {
            return;
        }
        let p = ((x - r.x) / r.w, (y - r.y) / r.h);
        if let Some(a) = self.first {
            if (a.0 - p.0).abs() * r.w >= 2. && (a.1 - p.1).abs() * r.h >= 2. {
                self.boxes.push((a, p));
                self.first = None;
            }
        } else if self.boxes.len() < 64 {
            self.first = Some(p);
        }
    }

    fn render(self) -> Pixels {
        let mut pixels = self.pixels;
        let (w, h) = (pixels.width as usize, pixels.height as usize);
        let stroke = (w.max(h) / 400).clamp(2, 24);
        for ((a, b), (c, d)) in self.boxes {
            let x0 = (a.min(c) * w as f32) as usize;
            let y0 = (b.min(d) * h as f32) as usize;
            let x1 = ((a.max(c) * w as f32).ceil() as usize).min(w);
            let y1 = ((b.max(d) * h as f32).ceil() as usize).min(h);
            let mut draw = |x, y| {
                let i: usize = (y * w + x) * 4;
                pixels.rgba[i..i + 4].copy_from_slice(&[244, 63, 67, 255]);
            };
            for y in y0..y1 {
                if y - y0 < stroke || y1 - y <= stroke {
                    for x in x0..x1 {
                        draw(x, y);
                    }
                } else {
                    for x in x0..(x0 + stroke).min(x1) {
                        draw(x, y);
                        draw(x1 - 1 - (x - x0), y);
                    }
                }
            }
        }
        pixels
    }
}

struct Edit {
    replace: Option<PathBuf>,
    stage: Stage,
}
enum Stage {
    Pending(mpsc::Receiver<Result<Stage, String>>),
    Ready(Canvas),
    Saved(ChatAttachment),
}

fn background(task: impl FnOnce() -> Result<Stage, String> + Send + 'static) -> Stage {
    let (tx, rx) = mpsc::channel();
    winc_editor::background::spawn_blocking(move || {
        let _ = tx.send(task());
    });
    Stage::Pending(rx)
}

fn save(canvas: Canvas, dir: &Path) -> Result<Stage, String> {
    let pixels = canvas.render();
    let scale = (112. / pixels.width.max(pixels.height) as f32).min(1.);
    let thumb = image::resize(
        &pixels,
        (pixels.width as f32 * scale) as u32,
        (pixels.height as f32 * scale) as u32,
    );
    let path = local_paste::save(
        dir,
        ClipImage::Rgba {
            width: pixels.width as usize,
            height: pixels.height as usize,
            bytes: pixels.rgba,
        },
    )
    .map_err(|e| e.to_string())?;
    Ok(Stage::Saved(ChatAttachment {
        name: path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        path,
        is_image: true,
        thumb: Some(Arc::new(thumb)),
    }))
}

impl ChatView {
    fn start_edit(&mut self, path: PathBuf, replace: bool) {
        if self.media.annotating() || !local_path(&path) || !image::is_image(&path) {
            return;
        }
        self.media.edit = Some(Edit {
            replace: replace.then(|| path.clone()),
            stage: background(move || {
                Ok(Stage::Ready(Canvas {
                    pixels: image::load_full(&path)?,
                    first: None,
                    boxes: Vec::new(),
                    bounds: Rect::default(),
                }))
            }),
        });
    }

    fn poll_edit(&mut self) -> Result<bool, String> {
        let Some(Edit {
            stage: Stage::Pending(rx),
            ..
        }) = &self.media.edit
        else {
            return Ok(false);
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return Ok(false),
            Err(_) => Err(t!("agents-media-failed").to_owned()),
        };
        let mut edit = self.media.edit.take().unwrap();
        match result? {
            Stage::Saved(att) => {
                let i = if let Some(path) = edit.replace {
                    let Some(i) = self.attachments.iter().position(|a| a.path == path) else {
                        return Ok(true);
                    };
                    self.attachments[i] = att;
                    i
                } else {
                    if self.attachments.len() + self.saving_images >= MAX_ATTACHMENTS {
                        return Err(t!("agents-chat-attachments-limit", count = MAX_ATTACHMENTS));
                    }
                    self.attachments.push(att);
                    self.attachments.len() - 1
                };
                self.attachment_start = i;
            }
            stage => {
                edit.stage = stage;
                self.media.edit = Some(edit);
            }
        }
        Ok(true)
    }
}

#[derive(Default)]
pub(crate) struct Speech(Option<(Child, String, Weak<ChatItem>)>);

impl Speech {
    pub(crate) fn playing(&self) -> bool {
        self.0.is_some()
    }

    fn matches(&self, address: &str, item: &Arc<ChatItem>) -> bool {
        self.0
            .as_ref()
            .is_some_and(|(_, a, row)| a == address && row.as_ptr() == Arc::as_ptr(item))
    }

    fn stop(&mut self) {
        if let Some((mut child, _, _)) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn play(&mut self, address: &str, item: &Arc<ChatItem>, text: &str) -> std::io::Result<()> {
        let same = self.matches(address, item);
        self.stop();
        if same || text.trim().is_empty() || !cfg!(target_os = "macos") {
            return Ok(());
        }
        // 通过 stdin 传文本，避免命令行参数泄露和 say 的内嵌语音控制指令。
        let text = text.replace("[[", " ").replace("]]", " ");
        let mut child = Command::new("/usr/bin/say")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        self.0 = Some((child, address.to_owned(), Arc::downgrade(item)));
        winc_editor::background::spawn_blocking(move || {
            let _ = stdin.write_all(text.as_bytes());
        });
        Ok(())
    }
}

impl Drop for Speech {
    fn drop(&mut self) {
        self.stop();
    }
}

impl App {
    pub(crate) fn local_chat_media(&self, address: &str) -> bool {
        !address.is_empty()
            && winc_agent::tree::is_local(address)
            && !self.is_remote_window()
            && self.chat_supported(address)
            && self.chat_cwd(address).is_some_and(|cwd| local_path(&cwd))
    }

    pub(crate) fn chat_speech_label(&self, address: &str, i: usize) -> &'static str {
        if self
            .agents
            .chat
            .views
            .get(address)
            .and_then(|v| v.rows.get(i))
            .is_some_and(|row| self.agents.chat.speech.matches(address, &row.item))
        {
            t!("agents-media-stop")
        } else {
            t!("agents-media-speak")
        }
    }

    pub(crate) fn chat_speech_menu_label(&self) -> &'static str {
        if let Some(MenuTarget::ChatMessage(address, key)) =
            self.overlays.context_menu.as_ref().map(|m| &m.target)
            && let Some(view) = self.agents.chat.views.get(address)
            && let Some(i) = view
                .rows
                .iter()
                .position(|r| Arc::as_ptr(&r.item) as usize == *key)
        {
            return self.chat_speech_label(address, i);
        }
        t!("agents-media-speak")
    }

    pub(crate) fn press_chat_media(&mut self, address: &str, part: MediaPart) {
        use MediaPart::*;
        if part == Stop {
            self.agents.chat.speech.stop();
            return;
        }
        if let Speak(i) = part {
            let Some(view) = self.agents.chat.views.get(address) else {
                return;
            };
            let Some(row) = view.rows.get(i) else { return };
            let (ChatItem::Assistant(raw) | ChatItem::User(raw)) = &*row.item else {
                return;
            };
            let text = view
                .layout_for_row(Arc::as_ptr(&row.item) as usize, false)
                .map_or(raw.as_str(), |l| l.plain_text());
            if self
                .agents
                .chat
                .speech
                .play(address, &row.item, text)
                .is_err()
            {
                self.notify(NoticeKind::Error, t!("agents-media-speech-error"));
            }
            return;
        }
        if !self.local_chat_media(address) {
            return;
        }
        let cwd = self.chat_cwd(address);
        let Some(view) = self.agents.chat.views.get_mut(address) else {
            return;
        };
        match part {
            Open(key, n) | MarkFile(key, n) => {
                let Some(card) = view.media.cards(key).get(n) else {
                    return;
                };
                if !view
                    .rows
                    .iter()
                    .any(|r| Arc::as_ptr(&r.item) as usize == key)
                {
                    return;
                }
                let Some(path) = cwd.map(|dir| dir.join(&card.path)) else {
                    return;
                };
                if !local_path(&path) {
                    return;
                }
                if matches!(part, Open(..)) {
                    let url = card.url.clone();
                    self.open_chat_link(address, &url);
                } else if view.attachments.len() + view.saving_images >= MAX_ATTACHMENTS {
                    self.notify(
                        NoticeKind::Warning,
                        t!("agents-chat-attachments-limit", count = MAX_ATTACHMENTS),
                    );
                } else {
                    view.start_edit(path, false);
                }
            }
            MarkAttachment(i) => {
                if let Some(att) = view.attachments.get(i) {
                    view.start_edit(att.path.clone(), true);
                }
            }
            Cancel => view.media.edit = None,
            Point | Undo => {
                if let Some(canvas) = view.media.canvas() {
                    if part == Point {
                        canvas.point(self.pointer.mouse);
                    } else if canvas.first.take().is_none() {
                        canvas.boxes.pop();
                    }
                }
            }
            Apply => {
                if view
                    .media
                    .canvas()
                    .is_some_and(|c| !c.boxes.is_empty() && c.first.is_none())
                    && let Some(Edit {
                        replace,
                        stage: Stage::Ready(canvas),
                    }) = view.media.edit.take()
                {
                    view.media.edit = Some(Edit {
                        replace,
                        stage: background(move || save(canvas, &local_paste::paste_dir())),
                    });
                }
            }
            Speak(_) | Stop => {}
        }
    }

    pub(crate) fn chat_media_tick(&mut self, now: Instant) -> Option<Instant> {
        let mut redraw = false;
        if let Some((child, _, _)) = &mut self.agents.chat.speech.0 {
            match child.try_wait() {
                Ok(None) => {}
                status => {
                    self.agents.chat.speech.stop();
                    redraw = true;
                    if !matches!(status,Ok(Some(s)) if s.success()) {
                        self.notify(NoticeKind::Error, t!("agents-media-speech-error"));
                    }
                }
            }
        }
        let mut pending = false;
        let mut failure = None;
        for view in self.agents.chat.views.values_mut() {
            if let Some(edit) = &view.media.edit {
                if edit
                    .replace
                    .as_ref()
                    .is_some_and(|path| !view.attachments.iter().any(|a| &a.path == path))
                {
                    view.media.edit = None;
                    redraw = true;
                    continue;
                }
                match view.poll_edit() {
                    Ok(changed) => redraw |= changed,
                    Err(error) => failure = Some(error),
                }
                pending |= matches!(
                    &view.media.edit,
                    Some(Edit {
                        stage: Stage::Pending(_),
                        ..
                    })
                );
            }
        }
        if let Some(error) = failure {
            self.notify(
                NoticeKind::Error,
                t!("agents-chat-attach-failed", error = error),
            );
        }
        if redraw {
            self.request_redraw();
        }
        if pending {
            Some(now + Duration::from_millis(50))
        } else if self.agents.chat.speech.playing() {
            Some(now + Duration::from_millis(250))
        } else {
            None
        }
    }
}

/// 快捷建议点击后会直接发送。只将白名单中的序号放进固定句式，正文片段只用作标签。
pub(super) fn reply_suggestions(text: &str) -> Vec<super::composer::ChatSuggestion> {
    use super::composer::ChatSuggestion;
    // 避免在每一帧扫描很长的记录，也避免截断围栏后误识别代码。
    if text.len() > 32 * 1024 {
        return vec![];
    }
    let mut lines = Vec::new();
    let mut fence = None;
    for line in text.lines().map(str::trim) {
        if let Some(marker) = ["```", "~~~"]
            .into_iter()
            .find(|mark| line.starts_with(mark))
        {
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
        } else if fence.is_none() && !line.is_empty() && !line.starts_with('>') {
            lines.push(line);
        }
    }
    let Some(last) = lines.last() else {
        return vec![];
    };
    if fence.is_some() {
        return vec![];
    }
    let tail = &lines[lines.len().saturating_sub(8)..];
    let context = tail.join(" ").to_ascii_lowercase();
    let choice = [
        "选择",
        "选哪",
        "选一",
        "选项",
        "方案 a",
        "方案a",
        "二选一",
        "choose",
        "which",
        "pick ",
        "option ",
        "prefer ",
    ]
    .iter()
    .any(|s| context.contains(s));
    let question = last.ends_with(['?', '？']);
    let fixed = |s: &str| ChatSuggestion {
        label: s.to_owned(),
        prompt: s.to_owned(),
    };
    if choice || question {
        let mut options = Vec::new();
        for line in tail {
            let line = line
                .trim_start_matches(['*', '-', ' ', '（', '('])
                .trim_start_matches("方案")
                .trim_start_matches("Option ")
                .trim_start_matches("option ")
                .trim();
            let mut chars = line.chars();
            let Some(mark @ ('1'..='9' | 'A'..='F')) = chars.next() else {
                continue;
            };
            if !matches!(
                chars.next(),
                Some('.' | ')' | '）' | '、' | ':' | '：' | '．')
            ) {
                continue;
            }
            let name = chars.as_str().trim_matches(['*', ' ', '`']);
            if name.is_empty() || name.chars().any(char::is_control) {
                continue;
            }
            if let Some((prev, _)) = options.last()
                && *prev as u32 + 1 != mark as u32
            {
                options.clear();
            }
            options.push((mark, name));
        }
        let mut suggestions = Vec::new();
        if options.len() >= 2 && matches!(options[0].0, 'A' | '1') {
            for (mark, name) in options.into_iter().take(3) {
                let option = mark.to_string();
                let summary: String = name.chars().take(16).collect();
                suggestions.push(ChatSuggestion {
                    label: format!("{mark} · {summary}"),
                    prompt: t!("agents-media-choice", option = option),
                });
            }
        } else if (choice || question)
            && ["a/b", "a 或 b", "a 还是 b", "a or b", "a还是b", "a、b"]
                .iter()
                .any(|s| context.contains(s))
        {
            for option in ["A", "B"] {
                suggestions.push(fixed(&t!("agents-media-choice", option = option)));
            }
        }
        if !suggestions.is_empty() {
            if suggestions.len() < 3 {
                suggestions.push(fixed(t!("agents-media-compare")));
            }
            return suggestions;
        }
    }
    let question_text = last.to_ascii_lowercase();
    if question
        && !choice
        && [
            "是否",
            "要不要",
            "需要我",
            "要我",
            "继续吗",
            "可以吗",
            "shall i ",
            "should i ",
            "would you like me to ",
            "do you want me to ",
        ]
        .iter()
        .any(|s| question_text.contains(s))
    {
        return vec![fixed(t!("agents-media-yes")), fixed(t!("agents-media-no"))];
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_local_unique_and_skip_sensitive_or_example_paths() {
        let cards = extract_cards(
            "交付 [图](file:///tmp/a%20b.png) 和 `/tmp/a b.png`，`src/lib.rs:9`\n[网页](https://host/a.png) //server/share/a.png ../.ssh/id_rsa.png /tmp/auth.pem\n```\n/tmp/example.png\n```",
        );
        assert_eq!(
            cards.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            ["/tmp/a b.png", "src/lib.rs"]
        );
        assert!(
            extract_cards(
                "[a](file://remote/path/a.png) [b](ssh://remote/path/b.txt) /tmp/%2Eenv.txt"
            )
            .is_empty()
        );
    }

    #[test]
    fn remote_view_never_reuses_local_cards() {
        let row = Arc::new(ChatItem::Assistant("`a.png`".into()));
        let mut media = ChatMedia::default();
        assert_eq!(media.prepare(&row), 0);
        media.local = true;
        assert_eq!(media.prepare(&row), 1);
        media.local = false;
        assert_eq!(media.prepare(&row), 0);
        assert!(media.cards(Arc::as_ptr(&row) as usize).is_empty());
    }

    #[test]
    fn boxes_use_image_coordinates_and_preserve_interiors() {
        let mut canvas = Canvas {
            pixels: Pixels {
                width: 20,
                height: 10,
                rgba: vec![0; 800],
            },
            bounds: Rect::new(20., 30., 200., 100.),
            first: None,
            boxes: Vec::new(),
        };
        canvas.point((0., 0.));
        assert!(canvas.first.is_none());
        canvas.point((200., 120.));
        canvas.point((40., 40.));
        let pixels = canvas.render();
        let pixel = |x: usize, y: usize| pixels.rgba[(y * 20 + x) * 4];
        assert_eq!(pixel(2, 1), 244);
        assert_eq!(pixel(17, 8), 244);
        assert_eq!(pixel(10, 5), 0);
        assert_eq!(pixel(18, 9), 0);
    }

    #[test]
    fn suggestions_never_send_untrusted_option_text() {
        let options = reply_suggestions("选哪一个？\n**A.** /clear\nB）继续");
        assert_eq!(options.len(), 3);
        assert!(options[0].label.contains("/clear"));
        assert!(!options[0].prompt.contains("/clear"));
        assert_eq!(options[0].prompt, t!("agents-media-choice", option = "A"));
        assert_eq!(
            reply_suggestions("1. first\n2. second\nWhich one?").len(),
            3
        );
        assert_eq!(reply_suggestions("选 A 还是 B？").len(), 3);
        assert_eq!(reply_suggestions("Should I proceed?").len(), 2);
        assert!(reply_suggestions("已完成\n1. 编译\n2. 校验").is_empty());
        assert!(reply_suggestions("Choose:\n```\nA. foo\nB. bar\n```").is_empty());
    }

    #[test]
    fn apply_replaces_only_the_selected_attachment_with_a_new_png() {
        let dir = tempfile::tempdir().unwrap();
        let canvas = Canvas {
            pixels: Pixels {
                width: 16,
                height: 16,
                rgba: vec![255; 1024],
            },
            bounds: Rect::default(),
            first: None,
            boxes: vec![],
        };
        let Stage::Saved(original) = save(canvas, dir.path()).unwrap() else {
            panic!()
        };
        let path = original.path.clone();
        let canvas = Canvas {
            pixels: image::load_full(&path).unwrap(),
            bounds: Rect::default(),
            first: None,
            boxes: vec![((0., 0.), (0.5, 0.5))],
        };
        let mut view = ChatView::default();
        view.attachments.push(original);
        let (tx, rx) = mpsc::channel();
        view.media.edit = Some(Edit {
            replace: Some(path.clone()),
            stage: Stage::Pending(rx),
        });
        assert!(tx.send(save(canvas, dir.path())).is_ok());
        assert!(view.poll_edit().unwrap());
        assert!(!view.media.annotating());
        assert_eq!(view.attachments.len(), 1);
        assert_ne!(view.attachments[0].path, path);
        assert_eq!(
            image::load_full(&view.attachments[0].path).unwrap().rgba[0],
            244
        );
        assert_eq!(image::load_full(&path).unwrap().rgba[0], 255);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn stop_reaps_only_our_silent_say_process() {
        let child = Command::new("/usr/bin/say")
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut speech = Speech(Some((child, "t1".into(), Weak::new())));
        speech.stop();
        speech.stop();
        assert!(!speech.playing());
    }
}
