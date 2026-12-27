//! Core data model for AI-native Kanban boards.

use std::path::PathBuf;

use crate::{Registry, State};

/// Default auto-run concurrency cap for a newly created board.
pub const DEFAULT_PARALLEL: u8 = 5;
/// Maximum allowed auto-run concurrency cap.
pub const MAX_PARALLEL: u8 = 20;
/// Milliseconds a finished agent turn must stay stopped before moving `Doing -> Review`.
pub const SETTLE_MS: u64 = 4_000;
/// Maximum number of history events retained per card.
pub const HISTORY_MAX: usize = 40;
/// Maximum character length kept for a card's `last_reply`.
pub const REPLY_MAX: usize = 1_500;
/// Maximum character length for board and card titles.
pub const TITLE_MAX: usize = 200;
/// Maximum character length when deriving a fallback card title from its body.
pub const NAME_FALLBACK_MAX: usize = 60;
/// Maximum number of sibling open cards listed in `[Board context]`.
pub const SIBLING_MAX: usize = 15;

/// One of the four fixed columns on a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Column {
    /// Not started yet.
    Todo,
    /// Agent terminal is working or waiting on the user.
    Doing,
    /// Agent stopped; waiting for human acceptance.
    Review,
    /// Accepted and finished.
    Done,
}

impl Column {
    /// All four columns in left-to-right order.
    pub const ALL: [Self; 4] = [Self::Todo, Self::Doing, Self::Review, Self::Done];

    /// Stable wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Doing => "doing",
            Self::Review => "review",
            Self::Done => "done",
        }
    }

    /// Parses a wire identifier.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "todo" => Some(Self::Todo),
            "doing" => Some(Self::Doing),
            "review" => Some(Self::Review),
            "done" => Some(Self::Done),
            _ => None,
        }
    }

    /// Zero-based column index.
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Todo => 0,
            Self::Doing => 1,
            Self::Review => 2,
            Self::Done => 3,
        }
    }
}

/// Optional GitHub Issues sync configuration on a board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueSyncConfig {
    /// Repository slug in `owner/repo` format.
    pub repo: String,
    /// Optional label filter for incoming issues.
    pub label: Option<String>,
    /// Whether moving a linked card to `Done` closes its GitHub issue.
    pub close_on_done: bool,
    /// Issue numbers deleted locally so sync does not recreate them.
    pub skip: Vec<u64>,
    /// Most recent sync error message (machine-local; never written to project file).
    pub last_error: Option<String>,
}

/// A Kanban board holding cards for coding agents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Board {
    /// Stable board identifier (`b_<base36>`).
    pub id: String,
    /// Human-readable board name.
    pub name: String,
    /// Default working directory for starting cards (machine-local).
    pub cwd: Option<PathBuf>,
    /// Default agent command (e.g. `"claude"`, `"codex"`, `"pi"`).
    pub agent: Option<String>,
    /// Auto-run concurrency cap (`0` = manual only, `1..=20` = keep up to N in `Doing`).
    pub parallel: u8,
    /// Remembers the last non-zero `parallel` value when auto-run is toggled off.
    pub last_parallel: u8,
    /// Project directory whose `.winc/boards.json` shares team-visible fields.
    pub project_dir: Option<PathBuf>,
    /// Optional GitHub Issues synchronization settings.
    pub issue_sync: Option<IssueSyncConfig>,
    /// Creation timestamp in Unix milliseconds.
    pub created_ms: u64,
    /// Last modification timestamp in Unix milliseconds.
    pub updated_ms: u64,
}

/// Reference to the `hc` terminal executing a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardChat {
    /// `hc` terminal address (e.g. `"t7"`).
    pub address: String,
    /// Agent command or detected agent kind.
    pub agent: String,
    /// Timestamp when this chat was linked to the card (Unix ms).
    pub started_ms: u64,
}

/// Kind of lifecycle event recorded in a card's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardEventKind {
    /// Card was created.
    Created,
    /// Card moved between columns.
    Moved,
    /// An agent chat was started for the card.
    Started,
    /// A follow-up message was sent to the card's chat.
    Sent,
    /// An error occurred while starting or syncing.
    Error,
}

impl CardEventKind {
    /// Stable wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Moved => "moved",
            Self::Started => "started",
            Self::Sent => "sent",
            Self::Error => "error",
        }
    }

    /// Parses a wire identifier.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "created" => Some(Self::Created),
            "moved" => Some(Self::Moved),
            "started" => Some(Self::Started),
            "sent" => Some(Self::Sent),
            "error" => Some(Self::Error),
            _ => None,
        }
    }
}

/// One historical event on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardEvent {
    /// Timestamp in Unix milliseconds.
    pub at_ms: u64,
    /// Event kind.
    pub kind: CardEventKind,
    /// Source column (for moves).
    pub from: Option<Column>,
    /// Destination column (for creates/moves).
    pub to: Option<Column>,
    /// Associated `hc` terminal address, if any.
    pub address: Option<String>,
    /// Optional human-readable note.
    pub note: Option<String>,
}

/// Link from a card to a GitHub issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueRef {
    /// Repository slug (`owner/repo`).
    pub repo: String,
    /// GitHub issue number.
    pub number: u64,
    /// Web URL for the issue.
    pub url: String,
    /// Whether the remote issue is currently closed.
    pub closed: bool,
}

/// A task card on a board.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// Stable card identifier (`c_<base36>`).
    pub id: String,
    /// Owning board identifier.
    pub board_id: String,
    /// Short card title.
    pub title: String,
    /// Detailed task description (Markdown/plain text).
    pub body: String,
    /// Current column.
    pub column: Column,
    /// Sort order within `column`.
    pub order: usize,
    /// Optional working directory override (machine-local).
    pub cwd: Option<PathBuf>,
    /// Optional agent command override.
    pub agent: Option<String>,
    /// Linked `hc` terminal chat (machine-local).
    pub chat: Option<CardChat>,
    /// Clipped final output/reply captured when the agent stopped (machine-local).
    pub last_reply: Option<String>,
    /// Last error starting the card or closing its issue (machine-local).
    pub error: Option<String>,
    /// Recent lifecycle events, oldest first (machine-local).
    pub history: Vec<CardEvent>,
    /// Linked GitHub issue, if any.
    pub issue: Option<IssueRef>,
    /// True when adopted from an already-running agent via Gather (machine-local).
    pub tracked: bool,
    /// Creation timestamp in Unix milliseconds.
    pub created_ms: u64,
    /// Last update timestamp in Unix milliseconds.
    pub updated_ms: u64,
    /// When the card was first started (Unix ms).
    pub started_ms: Option<u64>,
    /// When the card moved to `Review` or `Done` (Unix ms).
    pub finished_ms: Option<u64>,
}

/// Live status of a card's linked `hc` terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CardLiveStatus {
    /// Agent is actively working.
    Working,
    /// Agent is waiting on user input, approval, or auth.
    Blocked,
    /// Agent finished a turn.
    Done,
    /// Agent is idle.
    Idle,
    /// Agent reported an error.
    Error,
    /// Terminal exited or no longer exists in the registry.
    Gone,
    /// Disconnected from `hc` or status not yet reported.
    Unknown,
}

/// Card counts for a board.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BoardCounts {
    /// Number of cards in `To do`.
    pub todo: usize,
    /// Number of cards in `In progress`.
    pub doing: usize,
    /// Number of cards in `Review`.
    pub review: usize,
    /// Number of cards in `Done`.
    pub done: usize,
    /// Number of `Doing` cards whose chat is blocked waiting on the user.
    pub needs_you: usize,
}

/// Returns the live status and optional title of a card's linked terminal.
///
/// Returns `None` when the card has no linked chat.
#[must_use]
pub fn card_live_status(
    card: &Card,
    reg: &Registry,
    connected: bool,
) -> Option<(CardLiveStatus, Option<String>)> {
    let chat = card.chat.as_ref()?;
    if !connected {
        return Some((CardLiveStatus::Unknown, None));
    }
    let Some(term) = reg.get(&chat.address) else {
        return Some((CardLiveStatus::Gone, None));
    };
    let title = term
        .status
        .as_ref()
        .and_then(|s| s.title.as_deref())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let trimmed = term.title.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .map(str::to_owned);
    if !term.live {
        return Some((CardLiveStatus::Gone, title));
    }
    let status = match term.state() {
        State::Working => CardLiveStatus::Working,
        State::Blocked(_) => CardLiveStatus::Blocked,
        State::Done => CardLiveStatus::Done,
        State::Idle => CardLiveStatus::Idle,
        State::Error => CardLiveStatus::Error,
        State::Exited => CardLiveStatus::Gone,
        State::Unreported | State::Unknown => CardLiveStatus::Unknown,
    };
    Some((status, title))
}

/// Returns `true` when `card` is in `Doing` and its agent is waiting on the user.
#[must_use]
pub fn card_needs_you(card: &Card, reg: &Registry, connected: bool) -> bool {
    card.column == Column::Doing
        && matches!(
            card_live_status(card, reg, connected),
            Some((CardLiveStatus::Blocked, _))
        )
}

/// Collapses internal whitespace to single spaces.
#[must_use]
pub fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Clips a string to at most `max_chars` Unicode scalar values, appending `…` if truncated.
#[must_use]
pub fn clip_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_none() {
        return prefix;
    }
    let mut clipped: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    while clipped.ends_with(char::is_whitespace) {
        clipped.pop();
    }
    clipped.push('…');
    clipped
}

/// Derives a concise card title from the first non-empty line of its body.
#[must_use]
pub fn fallback_title_from_body(body: &str) -> String {
    let first_line = body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let collapsed = collapse_whitespace(first_line);
    clip_chars(&collapsed, NAME_FALLBACK_MAX)
}
