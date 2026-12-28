//! 远端读取不产生本地 Source。上传与发送分开，完成上传后重新检查终端再交给原有发送队列。
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use winc_agent::RpcRequest;
use winc_agent::remote_chat::{self, Snapshot};
pub(super) use winc_agent::remote_chat::{safe_action, supported};
use winc_agent::transcript::{ChatItem, Front, TranscriptMeta};
use winc_i18n::t;

use super::{App, ChatProcess, Loaded, Phase, Row, Stage, UserEvent};

// 地址由 ChatView 隔离。Screen 只属于当前进程，读失败不改变上次确认的身份。
type Owner = (ChatProcess, Option<String>);

#[derive(Default)]
pub(super) struct Drafts {
    active: Option<Owner>,
    parked: Vec<(Owner, RemoteDraft)>,
}

impl Drafts {
    pub(super) fn has_parked(&self) -> bool {
        !self.parked.is_empty()
    }
}

struct RemoteDraft {
    field: super::TextField,
    attachments: Vec<super::ChatAttachment>,
    cites: Vec<super::ChatCite>,
    expanded: bool,
}

impl super::ChatView {
    pub(super) fn bind_remote_draft(&mut self, target: Option<ChatProcess>, session: Option<&str>) {
        let Some(process) = target else { return };
        let next = (process, session.map(str::to_owned));
        if self.remote_drafts.active.as_ref() == Some(&next) {
            return;
        }
        if let Some(old) = self.remote_drafts.active.replace(next.clone()) {
            // 读失败期间可能有迟到的发送。先归还旧身份，再清理异步附件与编辑状态。
            self.restore_unsent(true);
            if !self.field.text().is_empty()
                || !self.attachments.is_empty()
                || !self.cites.is_empty()
            {
                self.remote_drafts.parked.push((
                    old,
                    RemoteDraft {
                        field: std::mem::replace(&mut self.field, super::TextField::multiline()),
                        attachments: std::mem::take(&mut self.attachments),
                        cites: std::mem::take(&mut self.cites),
                        expanded: self.expanded,
                    },
                ));
            }
            self.unbind_draft();
        }
        if let Some(i) = self
            .remote_drafts
            .parked
            .iter()
            .position(|(owner, _)| owner == &next)
        {
            let (_, saved) = self.remote_drafts.parked.swap_remove(i);
            self.field = saved.field;
            self.attachments = saved.attachments;
            self.cites = saved.cites;
            self.expanded = saved.expanded;
        }
    }
}

fn row(item: Arc<ChatItem>) -> Row {
    let doc = match item.as_ref() {
        ChatItem::Assistant(text) => Some(Arc::new(winc_preview::markdown::parse(text))),
        _ => None,
    };
    Row {
        item,
        doc,
        meta: Default::default(),
    }
}

pub(super) fn snapshot_rows(items: Vec<Arc<ChatItem>>, previous: &[Row]) -> Vec<Row> {
    // 只复用同一位置、内容一致的项。窗口滑动或中途插入时宁可重新解析。
    items
        .into_iter()
        .enumerate()
        .map(|(i, item)| {
            if let Some(old) = previous.get(i).filter(|old| old.item == item) {
                old.clone()
            } else {
                row(item)
            }
        })
        .collect()
}

fn screen(text: &str) -> String {
    // 终端输出按代码块排版，包括其中的 Markdown 链接、HTML 与围栏。
    let mut body = t!("agents-remote-chat-screen").to_string();
    body.push('\n');
    for line in text.lines() {
        body.push_str("\n    ");
        body.push_str(line);
    }
    body
}

pub(super) fn load(
    hc: Option<&Path>,
    address: String,
    process: ChatProcess,
    front: &Front,
    previous: Option<&(Option<String>, Vec<Row>)>,
) -> Loaded {
    let result = hc.and_then(|hc| remote_chat::read(hc, &address, process.agent, front.pid));
    let attached = result.is_some();
    let previous = previous
        .filter(|(session, _)| match &result {
            Some(Snapshot::Conversation(_, _, id)) => session.as_ref() == Some(id),
            Some(Snapshot::Screen(_)) => session.is_none(),
            None => false,
        })
        .map_or(&[][..], |(_, rows)| rows.as_slice());
    let mut remote_id = None;
    let (rows, meta) = match result {
        Some(Snapshot::Conversation(items, meta, id)) => {
            remote_id = Some(id);
            (snapshot_rows(items, previous), meta)
        }
        Some(Snapshot::Screen(text)) => (
            snapshot_rows(vec![Arc::new(ChatItem::Assistant(screen(&text)))], previous),
            TranscriptMeta::default(),
        ),
        None => (
            vec![row(Arc::new(ChatItem::Error(
                t!("agents-remote-chat-read-failed").to_owned(),
            )))],
            TranscriptMeta::default(),
        ),
    };
    Loaded {
        address,
        process,
        attached,
        source: None,
        remote_id,
        rows: Some(rows),
        phase: Phase::Ready,
        meta,
    }
}

#[derive(Default)]
pub(super) struct Transfers(Vec<Transfer>);

struct Transfer {
    address: String,
    seq: u64,
    process: ChatProcess,
    rx: Receiver<Option<Vec<String>>>,
    // 窗口关闭、断线或进程变化后，后台不再启动下一份上传。
    _active: Arc<()>,
}

fn message(address: &str, body: &str, tokens: &[String]) -> RpcRequest {
    let mut text = tokens.join(" ");
    if !text.is_empty() && !body.is_empty() {
        text.push('\n');
    }
    text.push_str(body);
    RpcRequest::Send {
        terminal: address.to_owned(),
        text,
    }
}

impl App {
    fn remote_failed(&mut self, address: &str, note: Option<&str>) {
        if let Some(view) = self.agents.chat.views.get_mut(address) {
            view.restore_unsent(false);
            if let Some(note) = note {
                view.note = Some(note.to_owned());
            }
        }
        self.request_redraw();
    }

    pub(super) fn send_remote_chat(&mut self, address: &str, at: usize) {
        if !self.chat_can_send(address) {
            self.remote_failed(address, None);
            return;
        }
        let view = &self.agents.chat.views[address];
        let Some(process) = view.target else { return };
        let out = &view.outgoing[at];
        let body = out.text.clone();
        if out.attachments.is_empty() {
            self.deliver_remote(address, at, message(address, &body, &[]));
            return;
        }
        if !body.is_empty() && !safe_action(address, &message(address, &body, &[])) {
            self.remote_failed(address, Some(t!("agents-remote-chat-unsafe")));
            return;
        }
        let files: Vec<_> = out.attachments.iter().map(|a| a.path.clone()).collect();
        let hc = self.agents_hub().borrow().hc_path().map(Path::to_owned);
        let Some(hc) = hc.filter(|_| files.iter().all(|p| winc_backend::locate(p).is_none()))
        else {
            self.remote_failed(address, Some(t!("agents-remote-chat-upload-failed")));
            return;
        };
        let seq = self.agents.chat.next_rewind_seq;
        self.agents.chat.next_rewind_seq += 1;
        let (tx, rx) = mpsc::channel();
        self.agents.chat.views.get_mut(address).unwrap().outgoing[at].stage = Stage::Snapshot(seq);
        let active = Arc::new(());
        let pending = Arc::downgrade(&active);
        self.agents.chat.remote.0.push(Transfer {
            _active: active,
            address: address.to_owned(),
            seq,
            process,
            rx,
        });
        let address = address.to_owned();
        let proxy = self.link.proxy.clone();
        winc_editor::background::spawn_blocking(move || {
            let tokens = files
                .iter()
                .map(|file| {
                    let _active = pending.upgrade()?;
                    remote_chat::upload(&hc, &address, file)
                })
                .collect();
            let _ = tx.send(tokens);
            if let Some(proxy) = proxy {
                let _ = proxy.send_event(UserEvent::Agents);
            }
        });
    }

    pub(super) fn poll_remote_uploads(&mut self) {
        for transfer in std::mem::take(&mut self.agents.chat.remote.0) {
            let address = &transfer.address;
            let Some(view) = self.agents.chat.views.get(address) else {
                continue;
            };
            let Some(at) = view
                .outgoing
                .iter()
                .position(|o| o.stage == Stage::Snapshot(transfer.seq))
            else {
                continue;
            };
            if view.target != Some(transfer.process)
                || self.chat_process(address) != Some(transfer.process)
            {
                self.remote_failed(address, Some(t!("agents-remote-chat-changed")));
                continue;
            }
            match transfer.rx.try_recv() {
                Ok(Some(tokens)) => {
                    let request = message(address, &view.outgoing[at].text, &tokens);
                    self.deliver_remote(address, at, request);
                }
                Err(TryRecvError::Empty) => self.agents.chat.remote.0.push(transfer),
                _ => self.remote_failed(address, Some(t!("agents-remote-chat-upload-failed"))),
            }
        }
    }

    fn deliver_remote(&mut self, address: &str, at: usize, request: RpcRequest) {
        if !safe_action(address, &request) {
            self.remote_failed(address, Some(t!("agents-remote-chat-unsafe")));
            return;
        }
        if !self.chat_can_send(address) {
            self.remote_failed(address, None);
            return;
        }
        let id = self
            .agents_hub()
            .borrow_mut()
            .request(self.link.key, request);
        if let Some(id) = id {
            self.agents.chat.views.get_mut(address).unwrap().outgoing[at].stage =
                Stage::Sending(id);
        } else {
            self.remote_failed(address, Some(t!("agents-chat-disconnected")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_output_is_literal() {
        let raw = "~~~\n```\n[open](file:///etc/passwd)\n![img](/tmp/f)\n<div>";
        let doc = winc_preview::markdown::parse(&screen(raw));
        assert!(
            matches!(doc.blocks.as_slice(), [_, winc_preview::markdown::Block::Code {text, ..}] if text == raw)
        );
    }

    #[test]
    fn message_uses_only_uploaded_tokens_and_body() {
        let request = message("devbox/t1", "看这里", &["'/tmp/图 片.png'".into()]);
        assert!(
            matches!(request, RpcRequest::Send {text, ..} if text == "'/tmp/图 片.png'\n看这里")
        );
    }
}

#[cfg(test)]
#[test]
fn snapshot_reuses_only_unchanged_rows() {
    let make = |s: &str| Arc::new(ChatItem::Assistant(s.into()));
    let old = snapshot_rows(vec![make("**one**"), make("two")], &[]);
    let new = snapshot_rows(vec![make("**one**"), make("three")], &old);
    assert!(Arc::ptr_eq(
        old[0].doc.as_ref().unwrap(),
        new[0].doc.as_ref().unwrap()
    ));
    assert!(!Arc::ptr_eq(&old[1].item, &new[1].item));
}

#[cfg(test)]
mod draft_tests {
    use super::*;
    use winc_agent::transcript::ChatAgent;
    fn process() -> Option<ChatProcess> {
        Some(ChatProcess {
            agent: ChatAgent::OpenCode,
            created_ms: 1,
            pid: Some(123),
        })
    }

    #[test]
    fn remote_failure_then_other_session_does_not_inherit_draft() {
        let mut v = super::super::ChatView::default();
        v.bind_remote_draft(process(), Some("ses_A"));
        v.field.set_text("A 草稿");
        v.bind_remote_draft(None, None);
        v.bind_remote_draft(process(), Some("ses_B"));
        assert!(v.field.text().is_empty());
        v.field.set_text("B 草稿");
        v.bind_remote_draft(process(), Some("ses_A"));
        assert_eq!(v.field.text(), "A 草稿");
        v.bind_remote_draft(process(), Some("ses_B"));
        assert_eq!(v.field.text(), "B 草稿");
    }
    #[test]
    fn remote_screen_and_structured_drafts_restore_independently() {
        let mut v = super::super::ChatView::default();
        v.bind_remote_draft(process(), Some("ses_A"));
        v.field.set_text("A 草稿");
        v.expanded = true;
        let token = v.composer_token.clone();
        v.bind_remote_draft(process(), None);
        assert!(v.field.text().is_empty());
        assert!(!Arc::ptr_eq(&token, &v.composer_token));
        assert!(v.remote_drafts.has_parked());
        v.field.set_text("Screen 草稿");
        v.bind_remote_draft(process(), Some("ses_A"));
        assert_eq!(v.field.text(), "A 草稿");
        assert!(v.expanded);
        v.bind_remote_draft(process(), None);
        assert_eq!(v.field.text(), "Screen 草稿");
    }
}
