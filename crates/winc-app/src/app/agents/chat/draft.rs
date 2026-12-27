//! 草稿独立于终端连接与工作区现场。只在身份核对后恢复，绝不自动发送。
use super::{ChatAttachment, ChatCite, ChatView, TextField};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use winc_config::Json;

#[derive(Default)]
pub(super) struct Draft {
    pub(super) key: String,
    file: PathBuf,
    saved: String,
    sample_after: Option<Instant>,
    writing: Option<std::sync::mpsc::Receiver<bool>>,
}

fn location(root: &Path, key: &str) -> PathBuf {
    // 文件名不包含用户路径。恢复时另核对完整键。
    let hash = key.bytes().fold(14695981039346656037u64, |n, b| {
        (n ^ u64::from(b)).wrapping_mul(1099511628211)
    });
    root.join("chat-drafts").join(format!("{hash:016x}.json"))
}

fn encode(view: &ChatView) -> String {
    let (text, cites, files) = view.editing_rewind.as_ref().map_or(
        (view.field.text(), &view.cites, &view.attachments),
        |edit| {
            (
                edit.saved_text.as_str(),
                &edit.saved_cites,
                &edit.saved_attachments,
            )
        },
    );
    if text.is_empty() && cites.is_empty() && files.is_empty() {
        return String::new();
    }
    Json::object([
        ("key", Json::String(view.draft.key.clone())),
        ("text", Json::String(text.to_owned())),
        ("expanded", Json::Bool(view.expanded)),
        (
            "quotes",
            Json::Array(
                cites
                    .iter()
                    .map(|c| {
                        Json::object([
                            ("text", Json::String(c.text.clone())),
                            ("note", Json::String(c.note.text().to_owned())),
                            ("prefix", Json::String(c.prefix.clone())),
                            ("suffix", Json::String(c.suffix.clone())),
                            ("occ", Json::Number(c.occ as f64)),
                        ])
                    })
                    .collect(),
            ),
        ),
        (
            "files",
            Json::Array(
                files
                    .iter()
                    .map(|a| {
                        Json::object([
                            ("path", winc_config::files::tab_path_json(&a.path)),
                            ("image", Json::Bool(a.is_image)),
                        ])
                    })
                    .collect(),
            ),
        ),
    ])
    .compact()
}

fn persist(file: &Path, data: &str) -> bool {
    let result = if data.is_empty() {
        std::fs::remove_file(file).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })
    } else {
        winc_config::files::write_private(file, data)
    };
    if let Err(err) = result {
        eprintln!("plyra: chat draft: {err}");
        return false;
    }
    true
}

impl ChatView {
    pub(super) fn unbind_draft(&mut self) {
        self.save_draft(Instant::now(), true);
        self.draft = Draft::default();
        self.composer_token = std::sync::Arc::new(());
        self.saving_images = 0;
        self.media = Default::default();
        self.cite_start = 0;
        self.attachment_start = 0;
        self.popup.close();
        self.pending_jump = None;
        self.field = TextField::multiline();
        self.attachments.clear();
        self.cites.clear();
        self.active_cite_note = None;
        self.editing_rewind = None;
        self.cite_hints.clear();
        self.expanded = false;
        self.scroll = 0.;
        self.stick = true;
    }
    pub(super) fn bind_draft(&mut self, root: &Path, key: String, replace: bool) {
        if self.draft.key == key {
            return;
        }
        if replace {
            self.unbind_draft();
        }
        let file = location(root, &key);
        self.draft = Draft {
            key,
            file,
            ..Draft::default()
        };
        if !self.field.text().is_empty()
            || !self.cites.is_empty()
            || !self.attachments.is_empty()
            || self.editing_rewind.is_some()
        {
            return;
        }
        let Some(obj) = std::fs::read_to_string(&self.draft.file)
            .ok()
            .and_then(|s| Json::parse(&s))
        else {
            return;
        };
        if obj.get("key").and_then(Json::as_str) != Some(self.draft.key.as_str()) {
            return;
        }
        self.field
            .set_text(obj.get("text").and_then(Json::as_str).unwrap_or_default());
        self.field.set_caret(self.field.text().len(), false);
        self.expanded = obj.get("expanded").and_then(Json::as_bool) == Some(true);
        for c in obj
            .get("quotes")
            .and_then(Json::as_array)
            .unwrap_or_default()
            .iter()
            .take(super::MAX_CITES)
        {
            let read = |k| {
                c.get(k)
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let mut note = TextField::default();
            note.set_text(&read("note"));
            let id = self.alloc_cite_id();
            self.cites.push(ChatCite {
                id,
                text: read("text"),
                prefix: read("prefix"),
                suffix: read("suffix"),
                occ: c.get("occ").and_then(Json::as_number).unwrap_or_default() as usize,
                note,
            });
        }
        for a in obj
            .get("files")
            .and_then(Json::as_array)
            .unwrap_or_default()
            .iter()
            .take(super::composer::MAX_ATTACHMENTS)
        {
            let Some(path) = a.get("path").and_then(winc_config::files::read_tab_path) else {
                continue;
            };
            if !path.is_absolute() || !path.is_file() {
                continue;
            }
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            self.attachments.push(ChatAttachment {
                path,
                name,
                is_image: a.get("image").and_then(Json::as_bool) == Some(true),
                thumb: None,
            });
        }
        self.draft.saved = encode(self);
    }

    pub(super) fn save_draft(&mut self, now: Instant, flush: bool) -> Option<Instant> {
        if self.draft.key.is_empty() {
            return None;
        }
        if let Some(rx) = self.draft.writing.take() {
            let ok = if flush {
                rx.recv().unwrap_or(false)
            } else {
                match rx.try_recv() {
                    Ok(ok) => ok,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        self.draft.writing = Some(rx);
                        return Some(now + Duration::from_millis(150));
                    }
                    Err(_) => false,
                }
            };
            if !ok {
                self.draft.saved = String::from("\0");
            }
        }
        if !flush
            && let Some(due) = self.draft.sample_after
            && now < due
        {
            return Some(due);
        }
        self.draft.sample_after = Some(now + Duration::from_millis(500));
        let data = encode(self);
        if data == self.draft.saved {
            return None;
        }
        if flush {
            if persist(&self.draft.file, &data) {
                self.draft.saved = data;
            }
            return None;
        }
        self.draft.saved.clone_from(&data);
        let file = self.draft.file.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.draft.writing = Some(rx);
        winc_editor::background::spawn_blocking(move || {
            let _ = tx.send(persist(&file, &data));
        });
        Some(now + Duration::from_millis(150))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draft_is_bound_to_session_and_deleted_after_send() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = ChatView::default();
        v.bind_draft(dir.path(), "A".into(), false);
        v.field.set_text("未发\n内容");
        v.cites.push(
            super::super::cite::make_cite_from_message(
                1,
                super::super::CiteRole::Assistant,
                "测试",
            )
            .unwrap(),
        );
        v.bind_draft(dir.path(), "B".into(), true);
        assert!(v.field.text().is_empty() && v.cites.is_empty());
        let mut restored = ChatView::default();
        restored.bind_draft(dir.path(), "A".into(), false);
        assert_eq!(restored.field.text(), "未发\n内容");
        assert_eq!(restored.cites[0].text, "测试");
        restored.field.set_text("");
        restored.cites.clear();
        restored.save_draft(Instant::now(), true);
        assert!(!location(dir.path(), "A").exists());
    }
}
