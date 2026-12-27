//! `[Board context]` prompt construction and chat-bubble folding.

use std::fmt::Write as _;

use super::model::{Board, Card, Column, SIBLING_MAX, collapse_whitespace};

/// Delimiter separating the user's task text from board metadata injected for the agent.
pub const BOARD_CONTEXT_MARKER: &str = "\n\n---\n[Board context]";

/// Builds the initial task prompt sent to a coding agent when a card starts.
#[must_use]
pub fn build_card_task(board: &Board, card: &Card, siblings: &[&Card]) -> String {
    let mut out = String::new();
    let title = card.title.trim();
    let body = card.body.trim();
    if !title.is_empty() {
        out.push_str(title);
    }
    if !body.is_empty() {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(body);
    }
    out.push_str(BOARD_CONTEXT_MARKER);
    let _ = write!(
        out,
        "\nBoard: {} ({})\nCard: {} — {} (column: {})",
        collapse_whitespace(&board.name),
        board.id,
        card.id,
        collapse_whitespace(&card.title),
        card.column.as_str()
    );
    if let Some(cwd) = card.cwd.as_ref().or(board.cwd.as_ref()) {
        let _ = write!(out, "\nWorkspace: {}", cwd.display());
    }
    if let Some(issue) = &card.issue {
        let _ = write!(out, "\nIssue: {}#{} ({})", issue.repo, issue.number, issue.url);
    }
    let open: Vec<&&Card> = siblings
        .iter()
        .filter(|s| s.id != card.id && s.column != Column::Done)
        .take(SIBLING_MAX)
        .collect();
    if !open.is_empty() {
        out.push_str("\nOther open cards:");
        for sib in open {
            let _ = write!(
                out,
                "\n- {} [{}] {}",
                sib.id,
                sib.column.as_str(),
                collapse_whitespace(&sib.title)
            );
        }
    }
    out
}

/// Builds a follow-up prompt sent to a card's live agent chat.
#[must_use]
pub fn build_followup_prompt(board: &Board, card: &Card, note: &str) -> String {
    let trimmed = note.trim();
    let mut out = String::from(trimmed);
    out.push_str(BOARD_CONTEXT_MARKER);
    let _ = write!(
        out,
        "\nCard: {} · {} (Board: {})",
        card.id,
        collapse_whitespace(&card.title),
        collapse_whitespace(&board.name)
    );
    out
}

/// Splits a chat message into the human task text and the optional `[Board context]` block.
///
/// Matches both `\n` and `\r\n` line endings. When present, the returned context slice starts
/// at `[Board context]`.
#[must_use]
pub fn split_board_context(text: &str) -> (&str, Option<&str>) {
    // Try direct slice match first (zero allocation for the common `\n` case).
    if let Some(pos) = text.find(BOARD_CONTEXT_MARKER) {
        let task = text[..pos].trim_end_matches([' ', '\t', '\r', '\n']);
        let ctx_start = pos + "\n\n---\n".len();
        let ctx = text[ctx_start..].trim();
        return (task, (!ctx.is_empty()).then_some(ctx));
    }
    // Handle CRLF variant without allocating by scanning for the header marker directly.
    let marker_crlf = "\r\n\r\n---\r\n[Board context]";
    if let Some(pos) = text.find(marker_crlf) {
        let task = text[..pos].trim_end_matches([' ', '\t', '\r', '\n']);
        let ctx_start = pos + "\r\n\r\n---\r\n".len();
        let ctx = text[ctx_start..].trim();
        return (task, (!ctx.is_empty()).then_some(ctx));
    }
    let trimmed = text.trim_start_matches([' ', '\t', '\r', '\n']);
    if let Some(rest) = trimmed
        .strip_prefix("---\n[Board context]")
        .or_else(|| trimmed.strip_prefix("---\r\n[Board context]"))
    {
        let start = trimmed.len() - rest.len() - "[Board context]".len();
        return ("", Some(trimmed[start..].trim()));
    }
    (text, None)
}
