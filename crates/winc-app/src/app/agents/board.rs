//! AI-native Kanban boards controller and UI state inside `winc-app`.
//!
//! Ported from Alma's `Boards` (`desktop-native/internal/app/bd_page.go`, `bd_chatlink.go`).
//! The domain model, persistence, 4-second settle state machine, auto-run concurrency control,
//! gather adoption, and GitHub Issues sync live in [`winc_agent::board`].

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use cpui_render::Rect;
use winc_agent::board::{
    BoardAction, Column, DEFAULT_PARALLEL, IssueSyncConfig, MAX_PARALLEL, RemoteIssue,
    close_github_issue, detect_github_remote, fetch_github_issues,
};
use winc_agent::{RequestId, RpcRequest, RpcResponse, RunParams};
use winc_i18n::t;
use winit::event::KeyEvent;
use winit::keyboard::{Key, NamedKey};

use crate::app::{App, Drag, Focus, NoticeKind, UserEvent};
use crate::field::TextField;

/// Period between project `.winc/boards.json` mtime checks while a board tab is visible.
const PROJECT_SYNC_INTERVAL: Duration = Duration::from_secs(5);
/// Tick cadence while at least one card awaits its 4-second settle transition.
const SETTLE_TICK_INTERVAL: Duration = Duration::from_secs(1);
/// Horizontal drag threshold (logical px) before a card press becomes a reorder drag.
pub(crate) const CARD_DRAG_SLOP: f32 = 6.0;

/// Active text field inside the board page (inline composer, detail modal, or board dialog).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoardField {
    AddTitle,
    AddBody,
    DetailTitle,
    DetailBody,
    DetailFollowup,
    DialogName,
    DialogLabel,
}

/// Interactive hit targets drawn inside the Boards tab.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum BoardPart {
    SwitchBoard,
    SelectBoard(String),
    NewBoard,
    NewBoardWithAgent(&'static str),
    OpenSettings,
    Gather,
    SyncIssues,
    AddCardOpen,
    AddCardSubmit,
    AddCardCancel,
    AddCardTitleField,
    AddCardBodyField,
    AddCardAgent(Option<String>),
    CardOpen(String),
    CardRun(String),
    CardOpenChat(String),
    CardDone(String),
    CardSendBack(String),
    DetailClose,
    DetailTitleField,
    DetailBodyField,
    DetailFollowupField,
    DetailSave,
    DetailSendFollowup,
    DetailMove(Column),
    DetailRun,
    DetailOpenChat,
    DetailDelete,
    DetailAgent(Option<String>),
    DialogClose,
    DialogNameField,
    DialogLabelField,
    DialogToggleAutoRun,
    DialogParallelStep(i8),
    DialogAgent(Option<String>),
    DialogToggleProject,
    DialogToggleIssues,
    DialogToggleCloseIssues,
    DialogSave,
    DialogDelete,
    ModalSurface,
}

/// Card detail & follow-up modal form state.
#[derive(Debug, Clone)]
pub(crate) struct CardDetailForm {
    pub(crate) card_id: String,
    pub(crate) title: TextField,
    pub(crate) body: TextField,
    pub(crate) followup: TextField,
    pub(crate) agent: Option<String>,
    pub(crate) focus: BoardField,
    pub(crate) scroll: f32,
    pub(crate) content_h: f32,
    pub(crate) view_rect: Rect,
}

/// New-board / board-settings modal form state.
#[derive(Debug, Clone)]
pub(crate) struct BoardDialogForm {
    pub(crate) is_new: bool,
    pub(crate) board_id: Option<String>,
    pub(crate) name: TextField,
    pub(crate) agent: Option<String>,
    pub(crate) auto_run: bool,
    pub(crate) parallel: u8,
    pub(crate) store_in_project: bool,
    pub(crate) sync_issues: bool,
    pub(crate) issue_label: TextField,
    pub(crate) close_issues: bool,
    pub(crate) detected_remote: Option<String>,
    pub(crate) error: Option<String>,
    pub(crate) focus: BoardField,
}

/// Per-window UI state for the Boards tab.
pub(crate) struct BoardUiState {
    /// Independent of the sidebar, which can animate alongside the board.
    pub(crate) empty_art: super::EmptyArt,
    pub(crate) selected_board: Option<String>,
    pub(crate) switcher_open: bool,
    pub(crate) adding: bool,
    pub(crate) add_title: TextField,
    pub(crate) add_body: TextField,
    pub(crate) add_agent: Option<String>,
    pub(crate) add_focus: BoardField,
    pub(crate) detail: Option<CardDetailForm>,
    pub(crate) dialog: Option<BoardDialogForm>,
    pub(crate) scroll_x: f32,
    pub(crate) col_scroll: [f32; 4],
    pub(crate) col_rects: [Rect; 4],
    pub(crate) col_content_h: [f32; 4],
    pub(crate) board_rect: Rect,
    pub(crate) card_rects: HashMap<String, Rect>,
    pub(crate) switcher_anchor: Rect,
    pub(crate) drag_over: Option<(Column, usize)>,
    pub(crate) drag_card_id: Option<String>,
    pub(crate) drag_cursor: (f32, f32),
    pub(crate) syncing_issues: bool,
    pub(crate) next_settle_tick: Option<Instant>,
    pub(crate) last_project_sync: Option<Instant>,
    /// Pending `hc` `terminal.run` requests started by the board scheduler (never hijacks focus).
    pub(crate) pending_starts: HashMap<RequestId, (String, String)>,
    /// Test hook: capture outgoing `BoardAction`s when no live `hc` client is attached.
    #[cfg(test)]
    pub(crate) recorded_actions: Vec<BoardAction>,
}

impl Default for BoardUiState {
    fn default() -> Self {
        Self {
            empty_art: super::EmptyArt::default(),
            selected_board: None,
            switcher_open: false,
            adding: false,
            add_title: TextField::default(),
            add_body: TextField::default(),
            add_agent: None,
            add_focus: BoardField::AddTitle,
            detail: None,
            dialog: None,
            scroll_x: 0.0,
            col_scroll: [0.0; 4],
            col_rects: [Rect::default(); 4],
            col_content_h: [0.0; 4],
            board_rect: Rect::default(),
            card_rects: HashMap::new(),
            switcher_anchor: Rect::default(),
            drag_over: None,
            drag_card_id: None,
            drag_cursor: (0.0, 0.0),
            syncing_issues: false,
            next_settle_tick: None,
            last_project_sync: None,
            pending_starts: HashMap::new(),
            #[cfg(test)]
            recorded_actions: Vec::new(),
        }
    }
}

impl BoardUiState {
    /// Returns the currently focused [`TextField`], if an editable field is open.
    pub(crate) fn active_field(&self) -> Option<&TextField> {
        if let Some(d) = &self.dialog {
            return match d.focus {
                BoardField::DialogLabel => Some(&d.issue_label),
                _ => Some(&d.name),
            };
        }
        if let Some(det) = &self.detail {
            return match det.focus {
                BoardField::DetailTitle => Some(&det.title),
                BoardField::DetailBody => Some(&det.body),
                _ => Some(&det.followup),
            };
        }
        if self.adding {
            return match self.add_focus {
                BoardField::AddBody => Some(&self.add_body),
                _ => Some(&self.add_title),
            };
        }
        None
    }

    /// Returns a mutable reference to the currently focused [`TextField`], if any.
    pub(crate) fn active_field_mut(&mut self) -> Option<&mut TextField> {
        if let Some(d) = &mut self.dialog {
            return match d.focus {
                BoardField::DialogLabel => Some(&mut d.issue_label),
                _ => Some(&mut d.name),
            };
        }
        if let Some(det) = &mut self.detail {
            return match det.focus {
                BoardField::DetailTitle => Some(&mut det.title),
                BoardField::DetailBody => Some(&mut det.body),
                _ => Some(&mut det.followup),
            };
        }
        if self.adding {
            return match self.add_focus {
                BoardField::AddBody => Some(&mut self.add_body),
                _ => Some(&mut self.add_title),
            };
        }
        None
    }

    /// Whether a text field on the board page currently accepts typing / caret blinking.
    pub(crate) fn has_active_field(&self) -> bool {
        self.active_field().is_some()
    }
}

/// Current Unix timestamp in milliseconds.
pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl App {
    /// Whether the active editor tab is the Boards view.
    pub(crate) fn board_active(&self) -> bool {
        self.editor.active().is_some_and(|d| d.agents)
    }

    /// Returns the card id currently being dragged (after passing the drag threshold).
    pub(crate) fn board_dragging_card(&self) -> Option<&str> {
        matches!(self.pointer.drag, Drag::BoardCard { moving: true, .. })
            .then_some(self.agents.board.drag_card_id.as_deref())
            .flatten()
    }

    /// Ensures the selected board id points to an existing visible board, preferring the workspace board.
    pub(crate) fn ensure_selected_board(&mut self) -> Option<String> {
        let root = self.editor.root().map(std::path::Path::to_path_buf);
        let hub = self.agents_hub();
        let hub = hub.borrow();
        if let Some(id) = self.agents.board.selected_board.as_deref()
            && hub.boards.board(id).is_some()
        {
            return Some(id.to_owned());
        }
        let picked = root
            .as_deref()
            .and_then(|r| hub.boards.board_for_cwd(r))
            .or_else(|| hub.boards.boards().into_iter().next())
            .map(|b| b.id.clone());
        drop(hub);
        self.agents.board.selected_board = picked.clone();
        picked
    }

    /// Opens or focuses the Boards tab and syncs the current workspace's project board file.
    pub(crate) fn open_agent_boards(&mut self) {
        if !self.agents_enabled() {
            return;
        }
        self.ensure_agents_connected();
        self.ensure_agent_commands_probed();
        if let Some(root) = self.editor.root().map(std::path::Path::to_path_buf) {
            self.agents_hub().borrow_mut().boards.sync_project_dir(&root);
        }
        self.agents.board.last_project_sync = Some(Instant::now());
        self.ensure_selected_board();
        if let Some(idx) = self.editor.agents_index() {
            self.activate_tab(idx);
        } else {
            self.editor.new_agents(t!("agents-boards-title"));
        }
        self.set_focus(Focus::AgentBoard);
        self.reconcile_boards();
        self.request_redraw();
    }

    /// Opens the Boards tab focused on a specific board and optional card detail modal.
    pub(crate) fn open_board_card(&mut self, board_id: String, card_id: Option<String>) {
        self.agents.board.selected_board = Some(board_id);
        self.open_agent_boards();
        if let Some(cid) = card_id {
            self.open_card_detail(&cid);
        }
    }

    /// Reconciles all boards against live `hc` terminal states and executes triggered actions.
    pub(crate) fn reconcile_boards(&mut self) {
        let now = now_ms();
        let (changed, actions) = {
            let hub = self.agents_hub();
            let mut hub = hub.borrow_mut();
            let connected = *hub.state() == winc_agent::ConnectionState::Ready;
            let reg = hub.registry().clone();
            hub.boards.reconcile(&reg, connected, now)
        };
        if !actions.is_empty() {
            self.execute_board_actions(actions);
        }
        if changed && self.agents_view_visible() {
            self.request_redraw();
        }
    }

    /// Periodic wake for pending 4-second settle timers and `.winc/boards.json` polling.
    pub(crate) fn board_tick(&mut self, now: Instant) -> Option<Instant> {
        if !self.agents_enabled() {
            self.agents.board.next_settle_tick = None;
            return None;
        }
        let mut wake: Option<Instant> = None;
        let has_settle = self.agents_hub().borrow().boards.has_pending_settle();
        if has_settle {
            match self.agents.board.next_settle_tick {
                Some(due) if now < due => wake = Some(due),
                _ => {
                    self.reconcile_boards();
                    let next = now + SETTLE_TICK_INTERVAL;
                    self.agents.board.next_settle_tick = Some(next);
                    wake = Some(next);
                }
            }
        } else {
            self.agents.board.next_settle_tick = None;
        }
        if self.board_active()
            && let Some(root) = self.editor.root().map(std::path::Path::to_path_buf)
        {
            let due = self
                .agents
                .board
                .last_project_sync
                .map_or(now, |last| last + PROJECT_SYNC_INTERVAL);
            if now >= due {
                self.agents.board.last_project_sync = Some(now);
                let changed = self.agents_hub().borrow_mut().boards.sync_project_dir(&root);
                if changed {
                    self.ensure_selected_board();
                    self.request_redraw();
                }
                let next = now + PROJECT_SYNC_INTERVAL;
                wake = Some(wake.map_or(next, |w| w.min(next)));
            } else {
                wake = Some(wake.map_or(due, |w| w.min(due)));
            }
        }
        wake
    }

    /// Handles RPC replies belonging to board card launches; returns `true` if consumed.
    pub(crate) fn receive_board_response(
        &mut self,
        id: RequestId,
        result: &Result<RpcResponse, String>,
    ) -> bool {
        let Some((card_id, agent_cmd)) = self.agents.board.pending_starts.remove(&id) else {
            return false;
        };
        let now = now_ms();
        match result {
            Ok(RpcResponse::Run(term)) => {
                // Intentionally do NOT call `open_agent`: stay on the Boards tab so parallel starts are visible.
                self.agents_hub()
                    .borrow_mut()
                    .boards
                    .on_start_ok(&card_id, &term.address, &agent_cmd, now);
            }
            Ok(_) => {}
            Err(err) => {
                self.agents_hub()
                    .borrow_mut()
                    .boards
                    .on_start_err(&card_id, err, now);
                self.notify(NoticeKind::Error, err.clone());
            }
        }
        self.request_redraw();
        true
    }

    /// Executes side effects returned by `BoardStore`.
    pub(crate) fn execute_board_actions(&mut self, actions: Vec<BoardAction>) {
        for action in actions {
            #[cfg(test)]
            self.agents.board.recorded_actions.push(action.clone());
            match action {
                BoardAction::StartCard {
                    card_id,
                    board_id: _,
                    cwd,
                    agent,
                    prompt,
                } => {
                    let cmd = agent
                        .or_else(|| {
                            self.available_agent_commands()
                                .into_iter()
                                .next()
                                .map(|i| i.command)
                        })
                        .unwrap_or_else(|| "claude".to_owned());
                    let argv = match super::open::launch_argv(&cmd, Some(&prompt)) {
                        Ok(argv) => argv,
                        Err(err) => {
                            self.agents_hub()
                                .borrow_mut()
                                .boards
                                .on_start_err(&card_id, &err, now_ms());
                            continue;
                        }
                    };
                    let size = self.expected_agent_terminal_size();
                    let req = RpcRequest::Run(RunParams {
                        argv,
                        cwd: cwd.or_else(|| self.editor.root().map(PathBuf::from)),
                        on: None,
                        size: Some((size.cols, size.rows)),
                        name: None,
                    });
                    let req_id = self.agents_hub().borrow_mut().request(self.link.key, req);
                    if let Some(id) = req_id {
                        self.agents.board.pending_starts.insert(id, (card_id, cmd));
                    } else if !cfg!(test) {
                        self.agents_hub().borrow_mut().boards.on_start_err(
                            &card_id,
                            "hc is not connected",
                            now_ms(),
                        );
                    }
                }
                BoardAction::SendFollowup {
                    card_id: _,
                    address,
                    prompt,
                } => {
                    let req = RpcRequest::Send {
                        terminal: address,
                        text: prompt,
                    };
                    let _ = self.agents_hub().borrow_mut().request(self.link.key, req);
                }
                BoardAction::CloseIssue {
                    card_id,
                    cwd,
                    repo,
                    number,
                    comment,
                } => {
                    let Some(gh) = self.format.formatter.shell().find("gh") else {
                        self.agents_hub().borrow_mut().boards.on_close_issue_result(
                            &card_id,
                            Err(t!("agents-boards-no-gh").to_owned()),
                            now_ms(),
                        );
                        continue;
                    };
                    let proxy = self.link.proxy.clone();
                    winc_editor::background::spawn_blocking(move || {
                        let res = close_github_issue(&gh, &cwd, &repo, number, &comment);
                        if let Some(proxy) = proxy {
                            let _ = proxy.send_event(UserEvent::BoardIssueClosed {
                                card_id,
                                result: res,
                            });
                        }
                    });
                }
            }
        }
    }

    /// Starts a background `gh issue list` sync for `board_id`.
    pub(crate) fn sync_board_issues(&mut self, board_id: String) {
        if self.agents.board.syncing_issues {
            return;
        }
        let Some((cwd, repo, label)) = self.agents_hub().borrow().boards.board(&board_id).and_then(
            |b| {
                let sync = b.issue_sync.as_ref()?;
                let cwd = b.cwd.clone().or_else(|| self.editor.root().map(PathBuf::from))?;
                Some((cwd, sync.repo.clone(), sync.label.clone()))
            },
        ) else {
            return;
        };
        let Some(gh) = self.format.formatter.shell().find("gh") else {
            self.agents_hub()
                .borrow_mut()
                .boards
                .set_issue_sync_error(&board_id, t!("agents-boards-no-gh").to_owned());
            self.request_redraw();
            return;
        };
        self.agents.board.syncing_issues = true;
        let proxy = self.link.proxy.clone();
        winc_editor::background::spawn_blocking(move || {
            let result = fetch_github_issues(&gh, &cwd, &repo, label.as_deref());
            if let Some(proxy) = proxy {
                let _ = proxy.send_event(UserEvent::BoardIssuesSynced {
                    board_id,
                    repo,
                    result,
                });
            }
        });
        self.request_redraw();
    }

    /// Receives background GitHub issue sync results.
    pub(crate) fn board_issues_synced(
        &mut self,
        board_id: String,
        repo: String,
        result: Result<Vec<RemoteIssue>, String>,
    ) {
        self.agents.board.syncing_issues = false;
        match result {
            Ok(issues) => {
                let (_changed, actions) = self
                    .agents_hub()
                    .borrow_mut()
                    .boards
                    .apply_github_issues(&board_id, &repo, &issues, now_ms());
                self.execute_board_actions(actions);
            }
            Err(err) => {
                self.agents_hub()
                    .borrow_mut()
                    .boards
                    .set_issue_sync_error(&board_id, err);
            }
        }
        self.request_redraw();
    }

    /// Receives background GitHub issue close results.
    pub(crate) fn board_issue_closed(&mut self, card_id: String, result: Result<(), String>) {
        self.agents_hub()
            .borrow_mut()
            .boards
            .on_close_issue_result(&card_id, result, now_ms());
        self.request_redraw();
    }

    /// Handles clicks on [`BoardPart`] controls.
    pub(crate) fn press_board(&mut self, part: BoardPart) {
        self.set_focus(Focus::AgentBoard);
        match part {
            BoardPart::SwitchBoard => {
                self.agents.board.switcher_open = !self.agents.board.switcher_open;
            }
            BoardPart::SelectBoard(id) => {
                self.agents.board.selected_board = Some(id);
                self.agents.board.switcher_open = false;
                self.agents.board.adding = false;
                self.agents.board.col_scroll = [0.0; 4];
                self.agents.board.scroll_x = 0.0;
            }
            BoardPart::NewBoard | BoardPart::NewBoardWithAgent(_) => {
                self.agents.board.switcher_open = false;
                self.open_board_dialog(None);
                if let BoardPart::NewBoardWithAgent(agent) = part
                    && let Some(dialog) = &mut self.agents.board.dialog
                {
                    dialog.agent = Some(agent.to_owned());
                }
            }
            BoardPart::OpenSettings => {
                self.agents.board.switcher_open = false;
                if let Some(id) = self.ensure_selected_board() {
                    self.open_board_dialog(Some(id));
                }
            }
            BoardPart::Gather => {
                self.agents.board.switcher_open = false;
                if let Some(bid) = self.ensure_selected_board() {
                    let ws = self.editor.root().map(PathBuf::from);
                    let added = {
                        let hub = self.agents_hub();
                        let mut hub = hub.borrow_mut();
                        let reg = hub.registry().clone();
                        hub.boards.gather(&bid, &reg, ws.as_deref(), now_ms())
                    };
                    if added > 0 {
                        self.notify(
                            NoticeKind::Info,
                            t!("agents-boards-gather-added", count = added),
                        );
                    } else {
                        self.notify(NoticeKind::Info, t!("agents-boards-gather-none"));
                    }
                }
            }
            BoardPart::SyncIssues => {
                if let Some(bid) = self.ensure_selected_board() {
                    self.sync_board_issues(bid);
                }
            }
            BoardPart::AddCardOpen => {
                self.agents.board.switcher_open = false;
                self.agents.board.adding = true;
                self.agents.board.add_title = TextField::default();
                self.agents.board.add_body = TextField::default();
                self.agents.board.add_focus = BoardField::AddTitle;
            }
            BoardPart::AddCardSubmit => self.submit_inline_card(),
            BoardPart::AddCardCancel => {
                self.agents.board.adding = false;
            }
            BoardPart::AddCardTitleField => {
                self.agents.board.add_focus = BoardField::AddTitle;
                self.click_field(self.pointer.mouse.0, self.pointer.mouse.1);
            }
            BoardPart::AddCardBodyField => {
                self.agents.board.add_focus = BoardField::AddBody;
                self.click_field(self.pointer.mouse.0, self.pointer.mouse.1);
            }
            BoardPart::AddCardAgent(agent) => {
                self.agents.board.add_agent = agent;
            }
            BoardPart::CardOpen(id) => {
                self.agents.board.switcher_open = false;
                self.open_card_detail(&id);
            }
            BoardPart::CardRun(id) => {
                let actions = {
                    let hub = self.agents_hub();
                    let mut hub = hub.borrow_mut();
                    let connected = *hub.state() == winc_agent::ConnectionState::Ready;
                    let reg = hub.registry().clone();
                    hub.boards
                        .run_card_now(&id, &reg, connected, now_ms())
                        .unwrap_or_default()
                };
                self.execute_board_actions(actions);
            }
            BoardPart::CardOpenChat(id) => {
                let addr = self
                    .agents_hub()
                    .borrow()
                    .boards
                    .card(&id)
                    .and_then(|c| c.chat.as_ref().map(|ch| ch.address.clone()));
                if let Some(addr) = addr {
                    self.open_agent(&addr);
                }
            }
            BoardPart::CardDone(id) => {
                let actions = {
                    let hub = self.agents_hub();
                    let mut hub = hub.borrow_mut();
                    let connected = *hub.state() == winc_agent::ConnectionState::Ready;
                    let reg = hub.registry().clone();
                    hub.boards
                        .move_card(&id, Column::Done, None, &reg, connected, now_ms())
                        .unwrap_or_default()
                };
                self.execute_board_actions(actions);
            }
            BoardPart::CardSendBack(id) => {
                self.open_card_detail(&id);
                if let Some(det) = &mut self.agents.board.detail {
                    det.focus = BoardField::DetailFollowup;
                }
            }
            BoardPart::DetailClose => self.agents.board.detail = None,
            BoardPart::DetailTitleField => {
                if let Some(det) = &mut self.agents.board.detail {
                    det.focus = BoardField::DetailTitle;
                }
                self.click_field(self.pointer.mouse.0, self.pointer.mouse.1);
            }
            BoardPart::DetailBodyField => {
                if let Some(det) = &mut self.agents.board.detail {
                    det.focus = BoardField::DetailBody;
                }
                self.click_field(self.pointer.mouse.0, self.pointer.mouse.1);
            }
            BoardPart::DetailFollowupField => {
                if let Some(det) = &mut self.agents.board.detail {
                    det.focus = BoardField::DetailFollowup;
                }
                self.click_field(self.pointer.mouse.0, self.pointer.mouse.1);
            }
            BoardPart::DetailSave => self.save_card_detail(),
            BoardPart::DetailSendFollowup => self.send_card_detail_followup(),
            BoardPart::DetailMove(col) => {
                if let Some(cid) = self.agents.board.detail.as_ref().map(|d| d.card_id.clone()) {
                    let actions = {
                        let hub = self.agents_hub();
                        let mut hub = hub.borrow_mut();
                        let connected = *hub.state() == winc_agent::ConnectionState::Ready;
                        let reg = hub.registry().clone();
                        hub.boards
                            .move_card(&cid, col, None, &reg, connected, now_ms())
                            .unwrap_or_default()
                    };
                    self.execute_board_actions(actions);
                }
            }
            BoardPart::DetailRun => {
                if let Some(cid) = self.agents.board.detail.as_ref().map(|d| d.card_id.clone()) {
                    self.press_board(BoardPart::CardRun(cid));
                }
            }
            BoardPart::DetailOpenChat => {
                if let Some(cid) = self.agents.board.detail.as_ref().map(|d| d.card_id.clone()) {
                    self.agents.board.detail = None;
                    self.press_board(BoardPart::CardOpenChat(cid));
                }
            }
            BoardPart::DetailDelete => {
                if let Some(det) = self.agents.board.detail.take() {
                    self.agents_hub()
                        .borrow_mut()
                        .boards
                        .delete_card(&det.card_id);
                }
            }
            BoardPart::DetailAgent(agent) => {
                if let Some(det) = &mut self.agents.board.detail {
                    det.agent = agent;
                }
            }
            BoardPart::DialogClose => self.agents.board.dialog = None,
            BoardPart::DialogNameField => {
                if let Some(d) = &mut self.agents.board.dialog {
                    d.focus = BoardField::DialogName;
                }
                self.click_field(self.pointer.mouse.0, self.pointer.mouse.1);
            }
            BoardPart::DialogLabelField => {
                if let Some(d) = &mut self.agents.board.dialog {
                    d.focus = BoardField::DialogLabel;
                }
                self.click_field(self.pointer.mouse.0, self.pointer.mouse.1);
            }
            BoardPart::DialogToggleAutoRun => {
                if let Some(d) = &mut self.agents.board.dialog {
                    d.auto_run = !d.auto_run;
                }
            }
            BoardPart::DialogParallelStep(delta) => {
                if let Some(d) = &mut self.agents.board.dialog {
                    let next = (i16::from(d.parallel) + i16::from(delta))
                        .clamp(1, i16::from(MAX_PARALLEL)) as u8;
                    d.parallel = next;
                    d.auto_run = true;
                }
            }
            BoardPart::DialogAgent(agent) => {
                if let Some(d) = &mut self.agents.board.dialog {
                    d.agent = agent;
                }
            }
            BoardPart::DialogToggleProject => {
                if let Some(d) = &mut self.agents.board.dialog {
                    d.store_in_project = !d.store_in_project;
                }
            }
            BoardPart::DialogToggleIssues => {
                if let Some(d) = &mut self.agents.board.dialog {
                    if d.detected_remote.is_some() {
                        d.sync_issues = !d.sync_issues;
                    } else {
                        d.error = Some(t!("agents-boards-sync-issues-no-remote").to_owned());
                    }
                }
            }
            BoardPart::DialogToggleCloseIssues => {
                if let Some(d) = &mut self.agents.board.dialog {
                    d.close_issues = !d.close_issues;
                }
            }
            BoardPart::DialogSave => self.save_board_dialog(),
            BoardPart::DialogDelete => {
                if let Some(d) = self.agents.board.dialog.take()
                    && let Some(id) = d.board_id
                {
                    self.agents_hub().borrow_mut().boards.delete_board(&id);
                    if self.agents.board.selected_board.as_deref() == Some(id.as_str()) {
                        self.agents.board.selected_board = None;
                        self.ensure_selected_board();
                    }
                }
            }
            BoardPart::ModalSurface => {
                // Swallow click so backdrop close isn't triggered.
            }
        }
        self.request_redraw();
    }

    fn open_card_detail(&mut self, card_id: &str) {
        let Some(card) = self.agents_hub().borrow().boards.card(card_id).cloned() else {
            return;
        };
        let mut title = TextField::default();
        title.set_text(&card.title);
        let mut body = TextField::default();
        body.set_text(&card.body);
        self.agents.board.detail = Some(CardDetailForm {
            card_id: card.id,
            title,
            body,
            followup: TextField::default(),
            agent: card.agent,
            focus: BoardField::DetailFollowup,
            scroll: 0.0,
            content_h: 0.0,
            view_rect: Rect::default(),
        });
    }

    fn open_board_dialog(&mut self, board_id: Option<String>) {
        let workspace = self.editor.root().map(PathBuf::from);
        let detected_remote = if cfg!(test) {
            None
        } else {
            workspace.as_deref().and_then(detect_github_remote)
        };
        if let Some(id) = board_id
            && let Some(b) = self.agents_hub().borrow().boards.board(&id).cloned()
        {
            let mut name = TextField::default();
            name.set_text(&b.name);
            let mut label = TextField::default();
            if let Some(sync) = &b.issue_sync
                && let Some(l) = &sync.label
            {
                label.set_text(l);
            }
            let remote = b
                .issue_sync
                .as_ref()
                .map(|s| s.repo.clone())
                .or(detected_remote);
            self.agents.board.dialog = Some(BoardDialogForm {
                is_new: false,
                board_id: Some(b.id),
                name,
                agent: b.agent,
                auto_run: b.parallel > 0,
                parallel: if b.parallel > 0 {
                    b.parallel
                } else {
                    b.last_parallel.max(1)
                },
                store_in_project: b.project_dir.is_some(),
                sync_issues: b.issue_sync.is_some(),
                issue_label: label,
                close_issues: b.issue_sync.as_ref().is_none_or(|s| s.close_on_done),
                detected_remote: remote,
                error: None,
                focus: BoardField::DialogName,
            });
            return;
        }
        let mut name = TextField::default();
        if let Some(folder) = workspace.as_deref().and_then(|p| p.file_name()) {
            name.set_text(&folder.to_string_lossy());
        }
        self.agents.board.dialog = Some(BoardDialogForm {
            is_new: true,
            board_id: None,
            name,
            agent: None,
            auto_run: true,
            parallel: DEFAULT_PARALLEL,
            store_in_project: false,
            sync_issues: false,
            issue_label: TextField::default(),
            close_issues: true,
            detected_remote,
            error: None,
            focus: BoardField::DialogName,
        });
    }

    fn save_board_dialog(&mut self) {
        let Some(form) = self.agents.board.dialog.clone() else {
            return;
        };
        let workspace = self.editor.root().map(PathBuf::from);
        let parallel = if form.auto_run {
            form.parallel.clamp(1, MAX_PARALLEL)
        } else {
            0
        };
        let project_dir = form.store_in_project.then(|| workspace.clone()).flatten();
        let issue_sync = if form.sync_issues {
            form.detected_remote.clone().map(|repo| IssueSyncConfig {
                repo,
                label: {
                    let s = form.issue_label.text().trim();
                    (!s.is_empty()).then(|| s.to_owned())
                },
                close_on_done: form.close_issues,
                skip: Vec::new(),
                last_error: None,
            })
        } else {
            None
        };
        if form.is_new {
            let res = self.agents_hub().borrow_mut().boards.create_board(
                form.name.text(),
                workspace,
                form.agent,
                parallel,
                project_dir,
                issue_sync,
                now_ms(),
            );
            match res {
                Ok(id) => {
                    let should_sync = form.sync_issues;
                    self.agents.board.selected_board = Some(id.clone());
                    self.agents.board.dialog = None;
                    if should_sync && !cfg!(test) {
                        self.sync_board_issues(id);
                    }
                }
                Err(err) => {
                    if let Some(d) = &mut self.agents.board.dialog {
                        d.error = Some(err);
                    }
                }
            }
        } else if let Some(bid) = form.board_id {
            let res = self.agents_hub().borrow_mut().boards.update_board(
                &bid,
                Some(form.name.text()),
                Some(form.agent),
                Some(parallel),
                Some(project_dir),
                Some(issue_sync),
                now_ms(),
            );
            match res {
                Ok(actions) => {
                    let should_sync = form.sync_issues;
                    self.agents.board.dialog = None;
                    self.execute_board_actions(actions);
                    if should_sync && !cfg!(test) {
                        self.sync_board_issues(bid);
                    }
                }
                Err(err) => {
                    if let Some(d) = &mut self.agents.board.dialog {
                        d.error = Some(err);
                    }
                }
            }
        }
    }

    fn submit_inline_card(&mut self) {
        let title = self.agents.board.add_title.text().to_owned();
        let body = self.agents.board.add_body.text().to_owned();
        if title.trim().is_empty() && body.trim().is_empty() {
            return;
        }
        let Some(bid) = self.ensure_selected_board() else {
            return;
        };
        let agent = self.agents.board.add_agent.clone();
        let res = self.agents_hub().borrow_mut().boards.add_card(
            &bid,
            &title,
            &body,
            Column::Todo,
            None,
            agent,
            now_ms(),
        );
        if let Ok((_cid, actions)) = res {
            self.agents.board.add_title = TextField::default();
            self.agents.board.add_body = TextField::default();
            self.agents.board.add_focus = BoardField::AddTitle;
            self.execute_board_actions(actions);
        }
    }

    fn save_card_detail(&mut self) {
        let Some(det) = &self.agents.board.detail else {
            return;
        };
        let res = self.agents_hub().borrow_mut().boards.update_card(
            &det.card_id,
            Some(det.title.text()),
            Some(det.body.text()),
            None,
            Some(det.agent.clone()),
            now_ms(),
        );
        if res.is_ok() {
            self.agents.board.detail = None;
        }
    }

    fn send_card_detail_followup(&mut self) {
        let Some((cid, note)) = self.agents.board.detail.as_ref().map(|d| {
            (d.card_id.clone(), d.followup.text().to_owned())
        }) else {
            return;
        };
        if note.trim().is_empty() {
            return;
        }
        let actions = {
            let hub = self.agents_hub();
            let mut hub = hub.borrow_mut();
            let connected = *hub.state() == winc_agent::ConnectionState::Ready;
            let reg = hub.registry().clone();
            hub.boards
                .send_followup(&cid, &note, &reg, connected, now_ms())
                .unwrap_or_default()
        };
        if let Some(det) = &mut self.agents.board.detail {
            det.followup = TextField::default();
        }
        self.execute_board_actions(actions);
    }

    /// Keyboard handling when `Focus::AgentBoard` is active.
    pub(in crate::app) fn on_key_agent_board(&mut self, event: &KeyEvent, base: &str, cmd: bool) {
        match &event.logical_key {
            Key::Named(NamedKey::Escape) => {
                if self.agents.board.dialog.is_some() {
                    self.agents.board.dialog = None;
                } else if self.agents.board.switcher_open {
                    self.agents.board.switcher_open = false;
                } else if self.agents.board.detail.is_some() {
                    self.agents.board.detail = None;
                } else if self.agents.board.adding {
                    self.agents.board.adding = false;
                }
                self.request_redraw();
                return;
            }
            Key::Named(NamedKey::Tab) => {
                if let Some(d) = &mut self.agents.board.dialog {
                    d.focus = if d.focus == BoardField::DialogName && d.sync_issues {
                        BoardField::DialogLabel
                    } else {
                        BoardField::DialogName
                    };
                    self.request_redraw();
                    return;
                }
                if let Some(det) = &mut self.agents.board.detail {
                    det.focus = match det.focus {
                        BoardField::DetailTitle => BoardField::DetailBody,
                        BoardField::DetailBody => BoardField::DetailFollowup,
                        _ => BoardField::DetailTitle,
                    };
                    self.request_redraw();
                    return;
                }
                if self.agents.board.adding {
                    self.agents.board.add_focus = if self.agents.board.add_focus == BoardField::AddTitle
                    {
                        BoardField::AddBody
                    } else {
                        BoardField::AddTitle
                    };
                    self.request_redraw();
                    return;
                }
            }
            Key::Named(NamedKey::Enter) => {
                if let Some(d) = &self.agents.board.dialog {
                    if d.focus == BoardField::DialogName || cmd {
                        self.save_board_dialog();
                        self.request_redraw();
                        return;
                    }
                } else if let Some(det) = &self.agents.board.detail {
                    match det.focus {
                        BoardField::DetailFollowup if !det.followup.text().trim().is_empty() => {
                            self.send_card_detail_followup();
                            self.request_redraw();
                            return;
                        }
                        BoardField::DetailTitle | BoardField::DetailBody if cmd => {
                            self.save_card_detail();
                            self.request_redraw();
                            return;
                        }
                        _ => {}
                    }
                } else if self.agents.board.adding
                    && (self.agents.board.add_focus == BoardField::AddTitle || cmd)
                {
                    self.submit_inline_card();
                    self.request_redraw();
                    return;
                }
            }
            _ => {}
        }

        if !self.agents.board.has_active_field() {
            if !cmd
                && (base.eq_ignore_ascii_case("n"))
                && self.agents.board.dialog.is_none()
                && self.agents.board.detail.is_none()
                && self.ensure_selected_board().is_some()
            {
                self.press_board(BoardPart::AddCardOpen);
            }
            return;
        }

        // Delegate standard text-editing keys to the focused field.
        self.on_key_field(event, base, cmd);
    }

    /// Updates card drag state and computes target column & insertion slot.
    pub(in crate::app) fn board_drag_move(&mut self, x: f32, y: f32) {
        let Drag::BoardCard { start, moving } = self.pointer.drag else {
            return;
        };
        let Some(card_id) = self.agents.board.drag_card_id.clone() else {
            return;
        };
        let dx = x - start.0;
        let dy = y - start.1;
        let now_moving = moving || (dx * dx + dy * dy >= CARD_DRAG_SLOP * CARD_DRAG_SLOP);
        self.pointer.drag = Drag::BoardCard {
            start,
            moving: now_moving,
        };
        self.agents.board.drag_cursor = (x, y);
        if now_moving {
            self.agents.board.drag_over = self.board_drop_slot(&card_id, x, y);
        }
        self.request_redraw();
    }

    /// Completes a card drag: moves the card on drag, or opens its detail modal on click.
    pub(in crate::app) fn board_finish_drag(&mut self, moving: bool) {
        let card_id = self.agents.board.drag_card_id.take();
        let over = self.agents.board.drag_over.take();
        let Some(card_id) = card_id else {
            return;
        };
        if !moving {
            self.press_board(BoardPart::CardOpen(card_id));
            return;
        }
        let Some((target, index)) = over else {
            self.request_redraw();
            return;
        };
        let actions = {
            let hub = self.agents_hub();
            let mut hub = hub.borrow_mut();
            let connected = *hub.state() == winc_agent::ConnectionState::Ready;
            let reg = hub.registry().clone();
            hub.boards
                .move_card(&card_id, target, Some(index), &reg, connected, now_ms())
                .unwrap_or_default()
        };
        self.execute_board_actions(actions);
        self.request_redraw();
    }

    fn board_drop_slot(&self, dragged_id: &str, x: f32, y: f32) -> Option<(Column, usize)> {
        let col_idx = self
            .agents
            .board
            .col_rects
            .iter()
            .position(|r| x >= r.x && x <= r.right() && y >= r.y && y <= r.bottom())?;
        let col = Column::ALL[col_idx];
        let bid = self.agents.board.selected_board.as_deref()?;
        let hub = self.agents_hub();
        let hub = hub.borrow();
        let mut slot = 0;
        for card in hub.boards.cards_in(bid, col) {
            if card.id == dragged_id {
                continue;
            }
            if let Some(rect) = self.agents.board.card_rects.get(&card.id)
                && y > rect.y + rect.h / 2.0
            {
                slot += 1;
            }
        }
        Some((col, slot))
    }

    /// Scrolls the board detail modal, hovered column, or horizontal column strip.
    pub(in crate::app) fn scroll_board(&mut self, dx: f32, dy: f32, pos: (f32, f32)) {
        if let Some(det) = &mut self.agents.board.detail {
            let max_y = (det.content_h - det.view_rect.h).max(0.0);
            det.scroll = (det.scroll - dy).clamp(0.0, max_y);
            return;
        }
        if self.agents.board.dialog.is_some() {
            return;
        }
        if dx.abs() > 0.1 {
            let view_w = self.agents.board.board_rect.w;
            let total_w = 28.0 + 4.0 * 236.0 + 3.0 * 10.0;
            let max_x = (total_w - view_w).max(0.0);
            self.agents.board.scroll_x = (self.agents.board.scroll_x - dx).clamp(0.0, max_x);
        }
        if let Some(col_idx) = self
            .agents
            .board
            .col_rects
            .iter()
            .position(|r| r.contains(pos.0, pos.1))
        {
            let max_y =
                (self.agents.board.col_content_h[col_idx] - self.agents.board.col_rects[col_idx].h)
                    .max(0.0);
            self.agents.board.col_scroll[col_idx] =
                (self.agents.board.col_scroll[col_idx] - dy).clamp(0.0, max_y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::snapshot;
    use winc_agent::{ConnectionState, Status, Terminal};

    fn test_app() -> App {
        let mut app = snapshot::blank_app(false);
        app.config.terminal_enabled = Some(true);
        app.config.agents_enabled = Some(true);
        app.agents.connected = true;
        app.layout.sidebar = Rect::new(0.0, 0.0, 260.0, 780.0);
        app.layout.editor = Rect::new(260.0, 40.0, 960.0, 740.0);
        app.layout.crumb = Rect::new(260.0, 40.0, 960.0, 28.0);
        app
    }

    fn mk_agent_term(addr: &str, cwd: &str, state: &str) -> Terminal {
        Terminal {
            address: addr.into(),
            parent: None,
            name: None,
            argv: vec!["claude".into()],
            cwd: PathBuf::from(cwd),
            foreground: None,
            title: format!("task {addr}"),
            reported: true,
            status: Some(Status {
                app: Some("claude".into()),
                state: state.into(),
                kind: (state == "blocked").then_some(winc_agent::Kind::Permission),
                title: Some(format!("job {addr}")),
                msg: None,
            }),
            status_ms: Some(1_000),
            created_ms: 1_000,
            live: true,
            exit_code: None,
            turn: 1,
        }
    }

    #[test]
    fn open_boards_tab_and_render_states() {
        let mut app = test_app();
        app.open_agent_boards();
        assert!(app.board_active());
        assert_eq!(app.focus, Focus::AgentBoard);

        // Render empty state cleanly.
        app.paint_now();

        // Create a board and add cards.
        let bid = app
            .agents_hub()
            .borrow_mut()
            .boards
            .create_board("Sprint 1", None, Some("claude".into()), 0, None, None, 100)
            .unwrap();
        app.agents.board.selected_board = Some(bid.clone());
        let (cid, _) = app
            .agents_hub()
            .borrow_mut()
            .boards
            .add_card(&bid, "Wire boards", "Port from Alma", Column::Todo, None, None, 101)
            .unwrap();

        app.paint_now();

        // Open card detail modal and settings dialog; ensure rendering succeeds.
        app.press_board(BoardPart::CardOpen(cid));
        assert!(app.agents.board.detail.is_some());
        app.paint_now();

        app.press_board(BoardPart::DetailClose);
        app.press_board(BoardPart::OpenSettings);
        assert!(app.agents.board.dialog.is_some());
        app.paint_now();
    }

    #[test]
    fn board_start_does_not_hijack_tab_and_crumb_links_back() {
        let mut app = test_app();
        app.open_agent_boards();
        let bid = app
            .agents_hub()
            .borrow_mut()
            .boards
            .create_board("Core", Some(PathBuf::from("/repo")), Some("claude".into()), 0, None, None, 10)
            .unwrap();
        app.agents.board.selected_board = Some(bid.clone());
        let (cid, _) = app
            .agents_hub()
            .borrow_mut()
            .boards
            .add_card(&bid, "Fix race", "details", Column::Todo, None, None, 11)
            .unwrap();

        app.press_board(BoardPart::CardRun(cid.clone()));
        assert!(matches!(
            app.agents.board.recorded_actions.as_slice(),
            [BoardAction::StartCard { card_id, .. }] if card_id == &cid
        ));

        // Simulate RPC reply completing launch: stays on Boards tab!
        app.agents.board.pending_starts.insert(99, (cid.clone(), "claude".into()));
        let term = mk_agent_term("t42", "/repo", "working");
        assert!(app.receive_board_response(99, &Ok(RpcResponse::Run(Box::new(term.clone())))));
        assert!(app.board_active());
        assert_eq!(
            app.agents_hub()
                .borrow()
                .boards
                .card(&cid)
                .and_then(|c| c.chat.as_ref())
                .map(|ch| ch.address.as_str()),
            Some("t42")
        );

        // Attach terminal tab and verify breadcrumb pill links back to the board card.
        app.agents_hub().borrow_mut().replace_for_test(vec![term], 1);
        app.agents_hub().borrow_mut().set_state_for_test(ConnectionState::Ready);
        app.attach_agent_tab_for_test("t42");
        app.paint_now();
        assert!(app.hits.agents.iter().any(|(_, t)| matches!(
            t,
            crate::app::agents::AgentTarget::OpenBoardCard { board_id, card_id }
                if board_id == &bid && card_id.as_deref() == Some(cid.as_str())
        )));
    }

    #[test]
    fn gather_and_context_folding_integration() {
        let mut app = test_app();
        let bid = app
            .agents_hub()
            .borrow_mut()
            .boards
            .create_board("Gather", Some(PathBuf::from("/repo")), None, 0, None, None, 10)
            .unwrap();
        app.agents.board.selected_board = Some(bid.clone());
        app.agents_hub().borrow_mut().replace_for_test(
            vec![
                mk_agent_term("t1", "/repo", "working"),
                mk_agent_term("t2", "/repo", "done"),
            ],
            1,
        );
        app.press_board(BoardPart::Gather);
        {
            let hub = app.agents_hub();
            let hub = hub.borrow();
            assert_eq!(hub.boards.cards_in(&bid, Column::Doing).len(), 1);
            assert_eq!(hub.boards.cards_in(&bid, Column::Review).len(), 1);
        }
        // Re-running gather does not duplicate.
        app.press_board(BoardPart::Gather);
        {
            let hub = app.agents_hub();
            let hub = hub.borrow();
            assert_eq!(hub.boards.cards_in(&bid, Column::Doing).len(), 1);
            assert_eq!(hub.boards.cards_in(&bid, Column::Review).len(), 1);
        }

        // Chat cite splitter strips [Board context].
        let (quotes, body) = crate::app::agents::chat::cite::split_user_cites(
            "Ship feature\n\n---\n[Board context]\nBoard: Demo (b_1)",
        );
        assert!(quotes.is_empty());
        assert_eq!(body, "Ship feature");
    }
}
