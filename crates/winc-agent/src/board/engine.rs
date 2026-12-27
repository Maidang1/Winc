//! In-memory and disk-backed board store, scheduler, settle timer, and gather engine.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::{Registry, describe, tree};

use super::context::{build_card_task, build_followup_prompt};
use super::issues::RemoteIssue;
use super::model::{
    Board, BoardCounts, Card, CardChat, CardEvent, CardEventKind, CardLiveStatus, Column,
    DEFAULT_PARALLEL, HISTORY_MAX, IssueRef, IssueSyncConfig, MAX_PARALLEL, REPLY_MAX, SETTLE_MS,
    TITLE_MAX, card_live_status, card_needs_you, clip_chars, fallback_title_from_body,
};
use super::store::{
    ProjectFileStamp, deserialize_local, file_stat, merge_project_dir, render_project_file,
    serialize_local, winc_project_file, write_atomic,
};

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

/// Side-effect action emitted by [`BoardStore`] for the UI host to execute against `hc` or `gh`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardAction {
    /// Start a new `hc` coding-agent terminal for `card_id`.
    StartCard {
        /// Card identifier.
        card_id: String,
        /// Owning board identifier.
        board_id: String,
        /// Working directory for the agent terminal.
        cwd: Option<PathBuf>,
        /// Optional agent command override.
        agent: Option<String>,
        /// Task prompt including `[Board context]`.
        prompt: String,
    },
    /// Send a follow-up message to an existing live `hc` terminal.
    SendFollowup {
        /// Card identifier.
        card_id: String,
        /// Target `hc` terminal address.
        address: String,
        /// Follow-up prompt including one-line `[Board context]`.
        prompt: String,
    },
    /// Close a linked GitHub issue after the card moved to `Done`.
    CloseIssue {
        /// Card identifier.
        card_id: String,
        /// Working directory for running `gh`.
        cwd: PathBuf,
        /// Repository slug (`owner/repo`).
        repo: String,
        /// GitHub issue number.
        number: u64,
        /// Closing comment posted to the issue.
        comment: String,
    },
}

/// Complete state and scheduling logic for Winc's AI-native boards.
#[derive(Debug, Clone)]
pub struct BoardStore {
    file: Option<PathBuf>,
    boards: Vec<Board>,
    cards: Vec<Card>,
    absent: HashSet<String>,
    starting: HashSet<String>,
    settle_since: HashMap<String, u64>,
    missing_ticks: HashMap<String, u8>,
    project_stamps: HashMap<PathBuf, ProjectFileStamp>,
}

impl Default for BoardStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl BoardStore {
    /// Creates an in-memory store (used in tests; never touches disk).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            file: None,
            boards: Vec::new(),
            cards: Vec::new(),
            absent: HashSet::new(),
            starting: HashSet::new(),
            settle_since: HashMap::new(),
            missing_ticks: HashMap::new(),
            project_stamps: HashMap::new(),
        }
    }

    /// Loads boards from `file` if provided and readable; falls back to empty store.
    #[must_use]
    pub fn load(file: Option<PathBuf>) -> Self {
        let mut store = Self::in_memory();
        store.file = file.clone();
        if let Some(path) = file
            && let Ok(raw) = std::fs::read_to_string(&path)
            && let Some((boards, cards)) = deserialize_local(&raw)
        {
            store.boards = boards;
            store.cards = cards;
        }
        store
    }

    /// Persists local `boards.json` and any dirty `.winc/boards.json` project files.
    pub fn save(&mut self) {
        if let Some(path) = &self.file {
            let text = serialize_local(&self.boards, &self.cards);
            let _ = write_atomic(path, &text);
        }
        let dirs: Vec<PathBuf> = self
            .boards
            .iter()
            .filter_map(|b| b.project_dir.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        for dir in dirs {
            self.save_project_dir(&dir);
        }
    }

    fn save_project_dir(&mut self, dir: &Path) {
        if let Some(stamp) = self.project_stamps.get(dir)
            && (stamp.broken || stamp.read_only_import)
        {
            return;
        }
        let matching: Vec<&Board> = self
            .boards
            .iter()
            .filter(|b| b.project_dir.as_deref() == Some(dir) && !self.absent.contains(&b.id))
            .collect();
        let path = winc_project_file(dir);
        if matching.is_empty() {
            return;
        }
        let foreign = self
            .project_stamps
            .get(dir)
            .map(|s| &s.foreign_boards)
            .cloned()
            .unwrap_or_default();
        let text = render_project_file(&matching, &self.cards, &foreign);
        if self
            .project_stamps
            .get(dir)
            .is_some_and(|s| s.path == path && s.last_text == text)
        {
            return;
        }
        if write_atomic(&path, &text).is_ok() {
            let (mtime, len) = file_stat(&path).unwrap_or((None, text.len() as u64));
            self.project_stamps.insert(
                dir.to_path_buf(),
                ProjectFileStamp {
                    path,
                    mtime,
                    len,
                    read_only_import: false,
                    broken: false,
                    last_text: text,
                    foreign_boards: foreign,
                },
            );
        }
    }

    /// Reads `<dir>/.winc/boards.json` (or read-only `.alma/boards.json`) if changed on disk.
    pub fn sync_project_dir(&mut self, dir: &Path) -> bool {
        let changed = merge_project_dir(
            dir,
            &mut self.boards,
            &mut self.cards,
            &mut self.absent,
            &mut self.project_stamps,
        );
        if changed && let Some(path) = &self.file {
            let text = serialize_local(&self.boards, &self.cards);
            let _ = write_atomic(path, &text);
        }
        changed
    }

    /// Returns all visible boards.
    #[must_use]
    pub fn boards(&self) -> Vec<&Board> {
        self.boards
            .iter()
            .filter(|b| !self.absent.contains(&b.id))
            .collect()
    }

    /// Finds a visible board by id.
    #[must_use]
    pub fn board(&self, id: &str) -> Option<&Board> {
        self.boards
            .iter()
            .find(|b| b.id == id && !self.absent.contains(&b.id))
    }

    /// Returns visible cards in `column` for `board_id`, sorted by `order`.
    #[must_use]
    pub fn cards_in(&self, board_id: &str, column: Column) -> Vec<&Card> {
        let mut out: Vec<&Card> = self
            .cards
            .iter()
            .filter(|c| {
                c.board_id == board_id && c.column == column && !self.absent.contains(&c.id)
            })
            .collect();
        out.sort_by_key(|c| (c.order, c.created_ms));
        out
    }

    /// Finds a visible card by id.
    #[must_use]
    pub fn card(&self, id: &str) -> Option<&Card> {
        self.cards
            .iter()
            .find(|c| c.id == id && !self.absent.contains(&c.id))
    }

    /// Computes live column and `needs_you` counts for a board.
    #[must_use]
    pub fn counts(&self, board_id: &str, reg: &Registry, connected: bool) -> BoardCounts {
        let mut counts = BoardCounts::default();
        for c in &self.cards {
            if c.board_id != board_id || self.absent.contains(&c.id) {
                continue;
            }
            match c.column {
                Column::Todo => counts.todo += 1,
                Column::Doing => counts.doing += 1,
                Column::Review => counts.review += 1,
                Column::Done => counts.done += 1,
            }
            if card_needs_you(c, reg, connected) {
                counts.needs_you += 1;
            }
        }
        counts
    }

    /// Total number of `Doing` cards across all visible boards waiting on the user.
    #[must_use]
    pub fn total_needs_you(&self, reg: &Registry, connected: bool) -> usize {
        self.boards
            .iter()
            .filter(|b| !self.absent.contains(&b.id))
            .map(|b| self.counts(&b.id, reg, connected).needs_you)
            .sum()
    }

    /// Finds the first visible board matching `cwd` (exact match preferred, then ancestor).
    #[must_use]
    pub fn board_for_cwd(&self, cwd: &Path) -> Option<&Board> {
        let canon = winc_config::files::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
        if let Some(exact) = self.boards().into_iter().find(|b| {
            b.cwd
                .as_deref()
                .map(|p| winc_config::files::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
                .as_deref()
                == Some(canon.as_path())
        }) {
            return Some(exact);
        }
        self.boards().into_iter().find(|b| {
            b.cwd.as_deref().is_some_and(|p| {
                let bp = winc_config::files::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                canon.starts_with(&bp)
            })
        })
    }

    /// Finds the latest-started visible card associated with terminal `address`.
    #[must_use]
    pub fn card_for_address(&self, address: &str) -> Option<(&Board, &Card)> {
        let card = self
            .cards
            .iter()
            .filter(|c| {
                !self.absent.contains(&c.id)
                    && c.chat.as_ref().is_some_and(|ch| ch.address == address)
            })
            .max_by_key(|c| c.started_ms.unwrap_or(0))?;
        let board = self.board(&card.board_id)?;
        Some((board, card))
    }

    /// Returns `true` when at least one card is waiting on its 4-second settle timer.
    #[must_use]
    pub fn has_pending_settle(&self) -> bool {
        !self.settle_since.is_empty()
    }

    /// Returns `true` if `card_id` is currently awaiting an `hc` launch reply.
    #[must_use]
    pub fn is_starting(&self, card_id: &str) -> bool {
        self.starting.contains(card_id)
    }

    /// Creates a new board and returns its id.
    ///
    /// # Errors
    ///
    /// Returns an error message when the name is empty or already taken.
    #[allow(clippy::too_many_arguments)]
    pub fn create_board(
        &mut self,
        name: &str,
        cwd: Option<PathBuf>,
        agent: Option<String>,
        parallel: u8,
        project_dir: Option<PathBuf>,
        issue_sync: Option<IssueSyncConfig>,
        now_ms: u64,
    ) -> Result<String, String> {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return Err("a board needs a name".into());
        }
        if self
            .boards()
            .iter()
            .any(|b| b.name.eq_ignore_ascii_case(trimmed))
        {
            return Err(format!("there is already a board \"{trimmed}\""));
        }
        let capped = parallel.min(MAX_PARALLEL);
        let id = new_id("b", now_ms);
        let board = Board {
            id: id.clone(),
            name: clip_chars(trimmed, TITLE_MAX),
            cwd,
            agent: normalize_opt(agent),
            parallel: capped,
            last_parallel: if capped > 0 { capped } else { DEFAULT_PARALLEL },
            project_dir,
            issue_sync,
            created_ms: now_ms,
            updated_ms: now_ms,
        };
        self.boards.push(board);
        self.save();
        Ok(id)
    }

    /// Updates an existing board's settings and triggers auto-run if room opened up.
    ///
    /// # Errors
    ///
    /// Returns an error message when the board is missing, name is empty, or duplicates another.
    #[allow(clippy::too_many_arguments)]
    pub fn update_board(
        &mut self,
        board_id: &str,
        name: Option<&str>,
        agent: Option<Option<String>>,
        parallel: Option<u8>,
        project_dir: Option<Option<PathBuf>>,
        issue_sync: Option<Option<IssueSyncConfig>>,
        now_ms: u64,
    ) -> Result<Vec<BoardAction>, String> {
        let idx = self
            .boards
            .iter()
            .position(|b| b.id == board_id && !self.absent.contains(&b.id))
            .ok_or_else(|| "board not found".to_owned())?;
        if let Some(raw_name) = name {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                return Err("a board needs a name".into());
            }
            if self
                .boards
                .iter()
                .enumerate()
                .any(|(i, b)| i != idx && !self.absent.contains(&b.id) && b.name.eq_ignore_ascii_case(trimmed))
            {
                return Err(format!("there is already a board \"{trimmed}\""));
            }
            self.boards[idx].name = clip_chars(trimmed, TITLE_MAX);
        }
        if let Some(next_agent) = agent {
            self.boards[idx].agent = normalize_opt(next_agent);
        }
        if let Some(next_parallel) = parallel {
            let capped = next_parallel.min(MAX_PARALLEL);
            self.boards[idx].parallel = capped;
            if capped > 0 {
                self.boards[idx].last_parallel = capped;
            }
        }
        if let Some(next_dir) = project_dir {
            self.boards[idx].project_dir = next_dir;
        }
        if let Some(next_sync) = issue_sync {
            let old_skip = self.boards[idx]
                .issue_sync
                .as_ref()
                .map(|s| s.skip.clone())
                .unwrap_or_default();
            self.boards[idx].issue_sync = next_sync.map(|mut s| {
                if s.skip.is_empty() {
                    s.skip = old_skip;
                }
                s
            });
        }
        self.boards[idx].updated_ms = now_ms;
        let actions = self.auto_run(board_id, now_ms);
        self.save();
        Ok(actions)
    }

    /// Deletes a board and all of its cards.
    pub fn delete_board(&mut self, board_id: &str) -> bool {
        let before = self.boards.len();
        self.boards.retain(|b| b.id != board_id);
        if self.boards.len() == before {
            return false;
        }
        let removed_cards: Vec<String> = self
            .cards
            .iter()
            .filter(|c| c.board_id == board_id)
            .map(|c| c.id.clone())
            .collect();
        for cid in removed_cards {
            self.starting.remove(&cid);
            self.settle_since.remove(&cid);
            self.missing_ticks.remove(&cid);
        }
        self.cards.retain(|c| c.board_id != board_id);
        self.absent.remove(board_id);
        self.save();
        true
    }

    /// Adds a card to a board. If placed straight into `Doing`, emits [`BoardAction::StartCard`].
    ///
    /// # Errors
    ///
    /// Returns an error when the board does not exist or both title and body are empty.
    #[allow(clippy::too_many_arguments)]
    pub fn add_card(
        &mut self,
        board_id: &str,
        title: &str,
        body: &str,
        column: Column,
        cwd: Option<PathBuf>,
        agent: Option<String>,
        now_ms: u64,
    ) -> Result<(String, Vec<BoardAction>), String> {
        if self.board(board_id).is_none() {
            return Err("board not found".into());
        }
        let mut resolved_title = title.trim().to_owned();
        if resolved_title.is_empty() && !body.trim().is_empty() {
            resolved_title = fallback_title_from_body(body);
        }
        if resolved_title.is_empty() {
            return Err("a card needs a title or details".into());
        }
        let stored_col = if column == Column::Doing {
            Column::Todo
        } else {
            column
        };
        let order = self.cards_in(board_id, stored_col).len();
        let id = new_id("c", now_ms);
        let mut card = Card {
            id: id.clone(),
            board_id: board_id.to_owned(),
            title: clip_chars(&resolved_title, TITLE_MAX),
            body: body.trim().to_owned(),
            column: stored_col,
            order,
            cwd,
            agent: normalize_opt(agent),
            chat: None,
            last_reply: None,
            error: None,
            history: Vec::new(),
            issue: None,
            tracked: false,
            created_ms: now_ms,
            updated_ms: now_ms,
            started_ms: None,
            finished_ms: None,
        };
        push_event(
            &mut card,
            CardEvent {
                at_ms: now_ms,
                kind: CardEventKind::Created,
                from: None,
                to: Some(stored_col),
                address: None,
                note: None,
            },
        );
        self.cards.push(card);
        let mut actions = Vec::new();
        if column == Column::Doing {
            if let Some(action) = self.prepare_start(&id, None, now_ms) {
                actions.push(action);
            }
        } else {
            actions.extend(self.auto_run(board_id, now_ms));
        }
        self.save();
        Ok((id, actions))
    }

    /// Updates a card's editable fields.
    ///
    /// # Errors
    ///
    /// Returns an error if the card does not exist or the title is empty.
    pub fn update_card(
        &mut self,
        card_id: &str,
        title: Option<&str>,
        body: Option<&str>,
        cwd: Option<Option<PathBuf>>,
        agent: Option<Option<String>>,
        now_ms: u64,
    ) -> Result<(), String> {
        let Some(card) = self
            .cards
            .iter_mut()
            .find(|c| c.id == card_id && !self.absent.contains(&c.id))
        else {
            return Err("card not found".into());
        };
        if let Some(raw_title) = title {
            let trimmed = raw_title.trim();
            if trimmed.is_empty() {
                return Err("a card needs a title".into());
            }
            card.title = clip_chars(trimmed, TITLE_MAX);
        }
        if let Some(next_body) = body {
            card.body = next_body.trim().to_owned();
        }
        if let Some(next_cwd) = cwd {
            card.cwd = next_cwd;
        }
        if let Some(next_agent) = agent {
            card.agent = normalize_opt(next_agent);
        }
        card.error = None;
        card.updated_ms = now_ms;
        self.save();
        Ok(())
    }

    /// Moves a card to `target` column at optional `index` and returns triggered actions.
    ///
    /// # Errors
    ///
    /// Returns an error if the card does not exist.
    pub fn move_card(
        &mut self,
        card_id: &str,
        target: Column,
        index: Option<usize>,
        reg: &Registry,
        connected: bool,
        now_ms: u64,
    ) -> Result<Vec<BoardAction>, String> {
        let Some(pos) = self
            .cards
            .iter()
            .position(|c| c.id == card_id && !self.absent.contains(&c.id))
        else {
            return Err("card not found".into());
        };
        let board_id = self.cards[pos].board_id.clone();
        let was = self.cards[pos].column;
        self.cards[pos].error = None;
        self.cards[pos].updated_ms = now_ms;
        self.place_card(card_id, &board_id, target, index);
        if was != target {
            self.settle_since.remove(card_id);
            self.missing_ticks.remove(card_id);
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == card_id) {
                if target == Column::Done {
                    card.finished_ms = Some(now_ms);
                }
                push_event(
                    card,
                    CardEvent {
                        at_ms: now_ms,
                        kind: CardEventKind::Moved,
                        from: Some(was),
                        to: Some(target),
                        address: None,
                        note: None,
                    },
                );
            }
        }
        let mut actions = Vec::new();
        let has_live_chat = self
            .card(card_id)
            .is_some_and(|c| !matches!(card_live_status(c, reg, connected), None | Some((CardLiveStatus::Gone, _))));
        if target == Column::Doing
            && was != Column::Doing
            && !has_live_chat
            && let Some(action) = self.prepare_start(card_id, None, now_ms)
        {
            actions.push(action);
        }
        if target == Column::Done
            && was != Column::Done
            && let Some(close) = self.prepare_close_issue(card_id)
        {
            actions.push(close);
        }
        actions.extend(self.auto_run(&board_id, now_ms));
        self.save();
        Ok(actions)
    }

    /// Starts a card immediately and moves it to `Doing`.
    ///
    /// # Errors
    ///
    /// Returns an error if the card does not exist.
    pub fn run_card_now(
        &mut self,
        card_id: &str,
        _reg: &Registry,
        _connected: bool,
        now_ms: u64,
    ) -> Result<Vec<BoardAction>, String> {
        if self.card(card_id).is_none() {
            return Err("card not found".into());
        }
        let mut actions = Vec::new();
        if let Some(action) = self.prepare_start(card_id, None, now_ms) {
            actions.push(action);
        }
        self.save();
        Ok(actions)
    }

    /// Sends a follow-up to the card's live chat, or restarts it with the note if gone.
    ///
    /// # Errors
    ///
    /// Returns an error if the card does not exist or `note` is empty.
    pub fn send_followup(
        &mut self,
        card_id: &str,
        note: &str,
        reg: &Registry,
        connected: bool,
        now_ms: u64,
    ) -> Result<Vec<BoardAction>, String> {
        let trimmed = note.trim();
        if trimmed.is_empty() {
            return Err("follow-up cannot be empty".into());
        }
        let Some((board_id, live_addr)) = self.card(card_id).map(|c| {
            let live = matches!(
                card_live_status(c, reg, connected),
                Some((
                    CardLiveStatus::Working
                        | CardLiveStatus::Blocked
                        | CardLiveStatus::Done
                        | CardLiveStatus::Idle
                        | CardLiveStatus::Error
                        | CardLiveStatus::Unknown,
                    _
                ))
            )
            .then(|| c.chat.as_ref().map(|ch| ch.address.clone()))
            .flatten();
            (c.board_id.clone(), live)
        }) else {
            return Err("card not found".into());
        };
        let Some(board) = self.board(&board_id).cloned() else {
            return Err("board not found".into());
        };
        self.settle_since.remove(card_id);
        self.missing_ticks.remove(card_id);
        let mut actions = Vec::new();
        if let Some(address) = live_addr {
            let was = self.card(card_id).map_or(Column::Review, |c| c.column);
            self.place_card(card_id, &board_id, Column::Doing, None);
            let card_snapshot = self.card(card_id).cloned();
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == card_id) {
                card.error = None;
                card.updated_ms = now_ms;
                push_event(
                    card,
                    CardEvent {
                        at_ms: now_ms,
                        kind: CardEventKind::Sent,
                        from: (was != Column::Doing).then_some(was),
                        to: Some(Column::Doing),
                        address: Some(address.clone()),
                        note: Some(clip_chars(trimmed, 120)),
                    },
                );
            }
            if let Some(snap) = card_snapshot {
                let prompt = build_followup_prompt(&board, &snap, trimmed);
                actions.push(BoardAction::SendFollowup {
                    card_id: card_id.to_owned(),
                    address,
                    prompt,
                });
            }
        } else if let Some(action) = self.prepare_start(card_id, Some(trimmed), now_ms) {
            actions.push(action);
        }
        self.save();
        Ok(actions)
    }

    /// Deletes a card. If it was linked to a GitHub issue, records its number in `skip`.
    pub fn delete_card(&mut self, card_id: &str) -> bool {
        let Some(pos) = self.cards.iter().position(|c| c.id == card_id) else {
            return false;
        };
        let removed = self.cards.remove(pos);
        if let Some(issue) = removed.issue
            && let Some(board) = self.boards.iter_mut().find(|b| b.id == removed.board_id)
            && let Some(sync) = &mut board.issue_sync
            && !sync.skip.contains(&issue.number)
        {
            sync.skip.push(issue.number);
        }
        self.starting.remove(card_id);
        self.settle_since.remove(card_id);
        self.missing_ticks.remove(card_id);
        self.absent.remove(card_id);
        self.reindex_board(&removed.board_id);
        self.save();
        true
    }

    /// Records a successful `hc` launch for `card_id`.
    pub fn on_start_ok(&mut self, card_id: &str, address: &str, agent: &str, now_ms: u64) {
        self.starting.remove(card_id);
        let Some(card) = self.cards.iter_mut().find(|c| c.id == card_id) else {
            return;
        };
        card.chat = Some(CardChat {
            address: address.to_owned(),
            agent: agent.to_owned(),
            started_ms: now_ms,
        });
        card.error = None;
        card.updated_ms = now_ms;
        if card.started_ms.is_none() {
            card.started_ms = Some(now_ms);
        }
        push_event(
            card,
            CardEvent {
                at_ms: now_ms,
                kind: CardEventKind::Started,
                from: None,
                to: Some(Column::Doing),
                address: Some(address.to_owned()),
                note: None,
            },
        );
        self.save();
    }

    /// Rolls a failed card launch back to `Todo` with its error message recorded.
    pub fn on_start_err(&mut self, card_id: &str, err: &str, now_ms: u64) {
        self.starting.remove(card_id);
        let Some(board_id) = self.cards.iter().find(|c| c.id == card_id).map(|c| c.board_id.clone())
        else {
            return;
        };
        self.place_card(card_id, &board_id, Column::Todo, Some(0));
        if let Some(card) = self.cards.iter_mut().find(|c| c.id == card_id) {
            let clipped = clip_chars(err.trim(), 240);
            card.error = Some(clipped.clone());
            card.updated_ms = now_ms;
            push_event(
                card,
                CardEvent {
                    at_ms: now_ms,
                    kind: CardEventKind::Error,
                    from: Some(Column::Doing),
                    to: Some(Column::Todo),
                    address: None,
                    note: Some(clipped),
                },
            );
        }
        self.save();
    }

    /// Records the result of closing a linked GitHub issue.
    pub fn on_close_issue_result(&mut self, card_id: &str, result: Result<(), String>, now_ms: u64) {
        let Some(card) = self.cards.iter_mut().find(|c| c.id == card_id) else {
            return;
        };
        match result {
            Ok(()) => {
                if let Some(issue) = &mut card.issue {
                    issue.closed = true;
                }
                card.error = None;
            }
            Err(err) => {
                let clipped = clip_chars(&err, 240);
                card.error = Some(clipped.clone());
                push_event(
                    card,
                    CardEvent {
                        at_ms: now_ms,
                        kind: CardEventKind::Error,
                        from: None,
                        to: None,
                        address: None,
                        note: Some(format!("closing issue: {clipped}")),
                    },
                );
            }
        }
        card.updated_ms = now_ms;
        self.save();
    }

    /// Reconciles card columns against live `hc` terminal states and applies auto-run.
    ///
    /// Returns `(changed, actions)`.
    pub fn reconcile(&mut self, reg: &Registry, connected: bool, now_ms: u64) -> (bool, Vec<BoardAction>) {
        let mut changed = false;
        let mut moved_to_review: Vec<(String, String, Option<String>)> = Vec::new();
        let mut resumed_to_doing: Vec<(String, String)> = Vec::new();

        for card in &self.cards {
            if self.absent.contains(&card.id) || card.chat.is_none() {
                continue;
            }
            let Some((status, _)) = card_live_status(card, reg, connected) else {
                continue;
            };
            let reply_hint = card.chat.as_ref().and_then(|ch| {
                let term = reg.get(&ch.address)?;
                term.status
                    .as_ref()
                    .and_then(|s| s.msg.as_deref().or(s.title.as_deref()))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| clip_chars(s, REPLY_MAX))
            });
            match status {
                CardLiveStatus::Working => {
                    self.settle_since.remove(&card.id);
                    self.missing_ticks.remove(&card.id);
                    if card.column == Column::Review {
                        resumed_to_doing.push((card.id.clone(), card.board_id.clone()));
                    }
                }
                CardLiveStatus::Blocked => {
                    self.settle_since.remove(&card.id);
                    self.missing_ticks.remove(&card.id);
                }
                CardLiveStatus::Done | CardLiveStatus::Idle | CardLiveStatus::Error => {
                    self.missing_ticks.remove(&card.id);
                    if card.column == Column::Doing {
                        let since = *self.settle_since.entry(card.id.clone()).or_insert(now_ms);
                        if now_ms.saturating_sub(since) >= SETTLE_MS {
                            self.settle_since.remove(&card.id);
                            moved_to_review.push((
                                card.id.clone(),
                                card.board_id.clone(),
                                reply_hint,
                            ));
                        }
                    } else {
                        self.settle_since.remove(&card.id);
                    }
                }
                CardLiveStatus::Gone => {
                    self.settle_since.remove(&card.id);
                    if card.column == Column::Doing && !self.starting.contains(&card.id) {
                        let exited_now = card
                            .chat
                            .as_ref()
                            .and_then(|ch| reg.get(&ch.address))
                            .is_some_and(|t| !t.live);
                        let ticks = self.missing_ticks.entry(card.id.clone()).or_insert(0);
                        *ticks = ticks.saturating_add(1);
                        if exited_now || *ticks >= 2 {
                            self.missing_ticks.remove(&card.id);
                            moved_to_review.push((
                                card.id.clone(),
                                card.board_id.clone(),
                                reply_hint,
                            ));
                        }
                    } else {
                        self.missing_ticks.remove(&card.id);
                    }
                }
                CardLiveStatus::Unknown => {
                    self.settle_since.remove(&card.id);
                }
            }
        }

        let mut affected_boards = HashSet::new();
        for (cid, bid) in resumed_to_doing {
            self.place_card(&cid, &bid, Column::Doing, None);
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == cid) {
                card.updated_ms = now_ms;
                push_event(
                    card,
                    CardEvent {
                        at_ms: now_ms,
                        kind: CardEventKind::Moved,
                        from: Some(Column::Review),
                        to: Some(Column::Doing),
                        address: card.chat.as_ref().map(|ch| ch.address.clone()),
                        note: None,
                    },
                );
            }
            changed = true;
            affected_boards.insert(bid);
        }
        for (cid, bid, reply) in moved_to_review {
            self.place_card(&cid, &bid, Column::Review, None);
            if let Some(card) = self.cards.iter_mut().find(|c| c.id == cid) {
                card.updated_ms = now_ms;
                card.finished_ms = Some(now_ms);
                if reply.is_some() {
                    card.last_reply = reply;
                }
                push_event(
                    card,
                    CardEvent {
                        at_ms: now_ms,
                        kind: CardEventKind::Moved,
                        from: Some(Column::Doing),
                        to: Some(Column::Review),
                        address: card.chat.as_ref().map(|ch| ch.address.clone()),
                        note: None,
                    },
                );
            }
            changed = true;
            affected_boards.insert(bid);
        }

        let mut actions = Vec::new();
        let board_ids: Vec<String> = self
            .boards
            .iter()
            .filter(|b| !self.absent.contains(&b.id) && b.parallel > 0)
            .map(|b| b.id.clone())
            .collect();
        for bid in board_ids {
            let started = self.auto_run(&bid, now_ms);
            if !started.is_empty() {
                changed = true;
                actions.extend(started);
            }
        }
        if changed {
            self.save();
        }
        (changed, actions)
    }

    /// Adopts every unlinked live local agent terminal into `board_id`.
    ///
    /// Idempotent: terminals already referenced by any card on any board are skipped.
    /// Returns the number of newly added cards.
    pub fn gather(
        &mut self,
        board_id: &str,
        reg: &Registry,
        workspace_filter: Option<&Path>,
        now_ms: u64,
    ) -> usize {
        let Some(board_cwd) = self.board(board_id).map(|b| b.cwd.clone()) else {
            return 0;
        };
        let filter = board_cwd.as_deref().or(workspace_filter);
        let held: HashSet<String> = self
            .cards
            .iter()
            .filter_map(|c| c.chat.as_ref().map(|ch| ch.address.clone()))
            .collect();
        let mut terms: Vec<_> = reg
            .iter()
            .filter(|t| {
                t.live
                    && tree::machine_of(&t.address).is_none()
                    && describe::is_agent(t)
                    && !held.contains(&t.address)
                    && filter.is_none_or(|dir| {
                        let tcwd = t.foreground.as_ref().map_or(&t.cwd, |f| &f.cwd);
                        let tcanon =
                            winc_config::files::canonicalize(tcwd).unwrap_or_else(|_| tcwd.clone());
                        let fcanon = winc_config::files::canonicalize(dir)
                            .unwrap_or_else(|_| dir.to_path_buf());
                        tcanon.starts_with(&fcanon) || fcanon.starts_with(&tcanon)
                    })
            })
            .collect();
        terms.sort_by(|a, b| a.address.cmp(&b.address));

        let mut added = 0;
        for term in terms {
            let state = term.state();
            let column = match state {
                crate::State::Working | crate::State::Blocked(_) => Column::Doing,
                _ => Column::Review,
            };
            let title = describe::job(term).unwrap_or_else(|| describe::name(term));
            let agent = describe::kind(term);
            let order = self.cards_in(board_id, column).len();
            let mut card = Card {
                id: new_id("c", now_ms),
                board_id: board_id.to_owned(),
                title: clip_chars(&title, TITLE_MAX),
                body: String::new(),
                column,
                order,
                cwd: Some(term.cwd.clone()),
                agent: Some(agent.clone()),
                chat: Some(CardChat {
                    address: term.address.clone(),
                    agent: agent.clone(),
                    started_ms: now_ms,
                }),
                last_reply: None,
                error: None,
                history: Vec::new(),
                issue: None,
                tracked: true,
                created_ms: now_ms,
                updated_ms: now_ms,
                started_ms: Some(now_ms),
                finished_ms: (column == Column::Review).then_some(now_ms),
            };
            push_event(
                &mut card,
                CardEvent {
                    at_ms: now_ms,
                    kind: CardEventKind::Created,
                    from: None,
                    to: Some(column),
                    address: Some(term.address.clone()),
                    note: Some(format!("from {agent} chat")),
                },
            );
            self.cards.push(card);
            added += 1;
        }
        if added > 0 {
            self.save();
        }
        added
    }

    /// Merges a fetched list of GitHub issues into `board_id`.
    pub fn apply_github_issues(
        &mut self,
        board_id: &str,
        repo: &str,
        issues: &[RemoteIssue],
        now_ms: u64,
    ) -> (bool, Vec<BoardAction>) {
        let Some(board_idx) = self
            .boards
            .iter()
            .position(|b| b.id == board_id && !self.absent.contains(&b.id))
        else {
            return (false, Vec::new());
        };
        let skip = self.boards[board_idx]
            .issue_sync
            .as_ref()
            .map(|s| s.skip.clone())
            .unwrap_or_default();
        if let Some(sync) = &mut self.boards[board_idx].issue_sync {
            sync.last_error = None;
        }
        let mut changed = false;
        for issue in issues {
            if skip.contains(&issue.number) {
                continue;
            }
            if let Some(card) = self.cards.iter_mut().find(|c| {
                c.board_id == board_id
                    && c.issue
                        .as_ref()
                        .is_some_and(|r| r.repo == repo && r.number == issue.number)
            }) {
                let was_closed = card.issue.as_ref().is_some_and(|r| r.closed);
                if let Some(r) = &mut card.issue {
                    r.url = issue.url.clone();
                    r.closed = issue.closed;
                }
                if issue.closed && !was_closed && card.column != Column::Done {
                    let cid = card.id.clone();
                    self.place_card(&cid, board_id, Column::Done, None);
                    if let Some(c) = self.cards.iter_mut().find(|c| c.id == cid) {
                        c.finished_ms = Some(now_ms);
                        c.updated_ms = now_ms;
                    }
                    changed = true;
                } else if !issue.closed && was_closed && card.column == Column::Done {
                    let cid = card.id.clone();
                    self.place_card(&cid, board_id, Column::Todo, None);
                    if let Some(c) = self.cards.iter_mut().find(|c| c.id == cid) {
                        c.updated_ms = now_ms;
                    }
                    changed = true;
                }
                continue;
            }
            if issue.closed {
                continue;
            }
            let order = self.cards_in(board_id, Column::Todo).len();
            let id = format!("c_gh_{}_{}", board_id.trim_start_matches("b_"), issue.number);
            let mut card = Card {
                id,
                board_id: board_id.to_owned(),
                title: clip_chars(issue.title.trim(), TITLE_MAX),
                body: issue.body.trim().to_owned(),
                column: Column::Todo,
                order,
                cwd: None,
                agent: None,
                chat: None,
                last_reply: None,
                error: None,
                history: Vec::new(),
                issue: Some(IssueRef {
                    repo: repo.to_owned(),
                    number: issue.number,
                    url: issue.url.clone(),
                    closed: false,
                }),
                tracked: false,
                created_ms: now_ms,
                updated_ms: now_ms,
                started_ms: None,
                finished_ms: None,
            };
            push_event(
                &mut card,
                CardEvent {
                    at_ms: now_ms,
                    kind: CardEventKind::Created,
                    from: None,
                    to: Some(Column::Todo),
                    address: None,
                    note: Some(format!("issue #{}", issue.number)),
                },
            );
            self.cards.push(card);
            changed = true;
        }
        let actions = self.auto_run(board_id, now_ms);
        if !actions.is_empty() {
            changed = true;
        }
        self.save();
        (changed, actions)
    }

    /// Stores a GitHub sync error message on `board_id` without disrupting other boards.
    pub fn set_issue_sync_error(&mut self, board_id: &str, err: String) {
        if let Some(board) = self.boards.iter_mut().find(|b| b.id == board_id)
            && let Some(sync) = &mut board.issue_sync
        {
            sync.last_error = Some(clip_chars(err.trim(), 240));
            self.save();
        }
    }

    fn auto_run(&mut self, board_id: &str, now_ms: u64) -> Vec<BoardAction> {
        let Some(parallel) = self.board(board_id).map(|b| usize::from(b.parallel)) else {
            return Vec::new();
        };
        if parallel == 0 {
            return Vec::new();
        }
        let mut actions = Vec::new();
        loop {
            let doing_count = self.cards_in(board_id, Column::Doing).len();
            if doing_count >= parallel {
                break;
            }
            let next_todo = self
                .cards_in(board_id, Column::Todo)
                .into_iter()
                .find(|c| c.error.is_none() && !self.starting.contains(&c.id))
                .map(|c| c.id.clone());
            let Some(cid) = next_todo else {
                break;
            };
            if let Some(action) = self.prepare_start(&cid, None, now_ms) {
                actions.push(action);
            } else {
                break;
            }
        }
        actions
    }

    fn prepare_start(&mut self, card_id: &str, extra_note: Option<&str>, now_ms: u64) -> Option<BoardAction> {
        if self.starting.contains(card_id) {
            return None;
        }
        let card = self.card(card_id)?.clone();
        let board = self.board(&card.board_id)?.clone();
        let siblings: Vec<&Card> = self
            .cards
            .iter()
            .filter(|c| c.board_id == board.id && !self.absent.contains(&c.id))
            .collect();
        let mut prompt = build_card_task(&board, &card, &siblings);
        if let Some(note) = extra_note.map(str::trim).filter(|s| !s.is_empty()) {
            prompt = format!("{prompt}\n\nFollow-up:\n{note}");
        }
        self.starting.insert(card_id.to_owned());
        self.place_card(card_id, &board.id, Column::Doing, None);
        if let Some(c) = self.cards.iter_mut().find(|c| c.id == card_id) {
            c.error = None;
            c.updated_ms = now_ms;
            if c.started_ms.is_none() {
                c.started_ms = Some(now_ms);
            }
        }
        Some(BoardAction::StartCard {
            card_id: card.id,
            board_id: board.id,
            cwd: card.cwd.or(board.cwd),
            agent: card.agent.or(board.agent),
            prompt,
        })
    }

    fn prepare_close_issue(&self, card_id: &str) -> Option<BoardAction> {
        let card = self.card(card_id)?;
        let board = self.board(&card.board_id)?;
        let sync = board.issue_sync.as_ref()?;
        if !sync.close_on_done {
            return None;
        }
        let issue = card.issue.as_ref()?;
        if issue.closed {
            return None;
        }
        let cwd = card.cwd.clone().or_else(|| board.cwd.clone())?;
        let mut comment = format!("Done in Winc (board \"{}\").", board.name);
        if let Some(reply) = card.last_reply.as_deref().filter(|s| !s.trim().is_empty()) {
            comment.push_str("\n\n");
            comment.push_str(reply.trim());
        }
        Some(BoardAction::CloseIssue {
            card_id: card.id.clone(),
            cwd,
            repo: issue.repo.clone(),
            number: issue.number,
            comment,
        })
    }

    fn place_card(&mut self, card_id: &str, board_id: &str, target: Column, index: Option<usize>) {
        let Some(pos) = self.cards.iter().position(|c| c.id == card_id) else {
            return;
        };
        let source = self.cards[pos].column;
        self.cards[pos].column = target;
        // Reorder target column with `card_id` inserted at `index` (or appended).
        let mut target_items: Vec<(usize, u64, String)> = self
            .cards
            .iter()
            .filter(|c| {
                c.board_id == board_id
                    && c.column == target
                    && c.id != card_id
                    && !self.absent.contains(&c.id)
            })
            .map(|c| (c.order, c.created_ms, c.id.clone()))
            .collect();
        target_items.sort_by_key(|(order, created, _)| (*order, *created));
        let mut target_ids: Vec<String> = target_items.into_iter().map(|(_, _, id)| id).collect();
        let at = index.map_or(target_ids.len(), |i| i.min(target_ids.len()));
        target_ids.insert(at, card_id.to_owned());
        for (idx, id) in target_ids.iter().enumerate() {
            if let Some(c) = self.cards.iter_mut().find(|c| c.id == *id) {
                c.order = idx;
            }
        }
        if source != target {
            self.reindex_column(board_id, source);
        }
    }

    fn reindex_board(&mut self, board_id: &str) {
        for col in Column::ALL {
            self.reindex_column(board_id, col);
        }
    }

    fn reindex_column(&mut self, board_id: &str, col: Column) {
        let mut ids: Vec<(usize, u64, String)> = self
            .cards
            .iter()
            .filter(|c| {
                c.board_id == board_id && c.column == col && !self.absent.contains(&c.id)
            })
            .map(|c| (c.order, c.created_ms, c.id.clone()))
            .collect();
        ids.sort_by_key(|(order, created, _)| (*order, *created));
        for (idx, (_, _, id)) in ids.into_iter().enumerate() {
            if let Some(c) = self.cards.iter_mut().find(|c| c.id == id) {
                c.order = idx;
            }
        }
    }
}

fn push_event(card: &mut Card, event: CardEvent) {
    card.history.push(event);
    if card.history.len() > HISTORY_MAX {
        let drop = card.history.len() - HISTORY_MAX;
        card.history.drain(0..drop);
    }
}

fn normalize_opt(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn new_id(prefix: &str, now_ms: u64) -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let mix = now_ms.wrapping_mul(0x9e37_79b9) ^ seq.wrapping_mul(0x517c_c1b7);
    let alphabet = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut n = mix;
    let mut suffix = String::with_capacity(6);
    for _ in 0..6 {
        suffix.push(alphabet[(n % 36) as usize] as char);
        n /= 36;
    }
    format!("{prefix}_{suffix}")
}
