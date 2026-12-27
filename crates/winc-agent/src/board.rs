//! AI-native Kanban task boards backed by `hc` (`herdr-core`) terminals.
//!
//! Ported from Alma's `Boards` design (`docs/board.md`, `server-go/internal/board/*`):
//! - Four fixed columns: `todo`, `doing`, `review`, `done`.
//! - Moving a card to `doing` with no live chat spawns an `hc` coding-agent terminal.
//! - A card whose chat stays stopped for [`SETTLE_MS`] (4 s) moves to `review`.
//! - Auto-run (`parallel > 0`, default [`DEFAULT_PARALLEL`]) keeps up to `N` cards in `doing`.
//! - Each task prompt carries a [`BOARD_CONTEXT_MARKER`] section that chat UIs fold away.
//! - Team-shared fields optionally sync with `<project>/.winc/boards.json` (and read-only
//!   import from `<project>/.alma/boards.json`).
//! - Optional GitHub Issues sync via the user's logged-in `gh` CLI.

pub mod context;
pub mod engine;
pub mod issues;
pub mod model;
pub mod store;

pub use context::{
    BOARD_CONTEXT_MARKER, build_card_task, build_followup_prompt, split_board_context,
};
pub use engine::{BoardAction, BoardStore};
pub use issues::{RemoteIssue, close_github_issue, detect_github_remote, fetch_github_issues};
pub use model::{
    Board, BoardCounts, Card, CardChat, CardEvent, CardEventKind, CardLiveStatus, Column,
    DEFAULT_PARALLEL, HISTORY_MAX, IssueRef, IssueSyncConfig, MAX_PARALLEL, NAME_FALLBACK_MAX,
    REPLY_MAX, SETTLE_MS, SIBLING_MAX, TITLE_MAX, card_live_status, card_needs_you,
    fallback_title_from_body,
};

#[cfg(test)]
mod tests;
