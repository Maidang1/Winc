//! Local (`boards.json`) and git-shareable (`.winc/boards.json` / `.alma/boards.json`)
//! persistence using [`winc_config::Json`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use winc_config::Json;
use winc_config::files::{create_temporary, replace_file, sync_file};

use super::model::{
    Board, Card, CardChat, CardEvent, CardEventKind, Column, DEFAULT_PARALLEL, IssueRef,
    IssueSyncConfig, MAX_PARALLEL,
};

/// Schema version written to both local and project `boards.json` files.
pub const BOARDS_FILE_VERSION: u64 = 1;

/// Last observed metadata and content state for a project boards file.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectFileStamp {
    /// File path actually read (`.winc/boards.json` or read-only `.alma/boards.json`).
    pub path: PathBuf,
    /// Last observed modification timestamp.
    pub mtime: Option<SystemTime>,
    /// Last observed file size in bytes.
    pub len: u64,
    /// True when the file was read from `.alma/boards.json` (read-only compatibility import).
    pub read_only_import: bool,
    /// True when the file exists but failed to parse (e.g. git merge conflict).
    pub broken: bool,
    /// Last rendered contents written or verified, to avoid redundant disk writes.
    pub last_text: String,
    /// Unknown/foreign board entries preserved untouched in `.winc/boards.json`.
    pub foreign_boards: BTreeMap<String, Json>,
}

/// Relative path to Winc's git-shareable project boards file.
#[must_use]
pub fn winc_project_file(dir: &Path) -> PathBuf {
    dir.join(".winc").join("boards.json")
}

/// Relative path to Alma's git-shareable project boards file (read-only import compatibility).
#[must_use]
pub fn alma_project_file(dir: &Path) -> PathBuf {
    dir.join(".alma").join("boards.json")
}

/// Serializes the full local state (`boards.json`, including machine-local fields).
#[must_use]
pub fn serialize_local(boards: &[Board], cards: &[Card]) -> String {
    let mut b_arr = Vec::with_capacity(boards.len());
    for b in boards {
        b_arr.push(board_to_local_json(b));
    }
    let mut c_arr = Vec::with_capacity(cards.len());
    for c in cards {
        c_arr.push(card_to_local_json(c));
    }
    let root = Json::object([
        ("version", Json::Number(BOARDS_FILE_VERSION as f64)),
        ("boards", Json::Array(b_arr)),
        ("cards", Json::Array(c_arr)),
    ]);
    let mut text = root.write(0);
    text.push('\n');
    text
}

/// Deserializes the full local state from `boards.json`.
#[must_use]
pub fn deserialize_local(raw: &str) -> Option<(Vec<Board>, Vec<Card>)> {
    let root = Json::parse(raw)?;
    let boards = root
        .get("boards")
        .and_then(Json::as_array)
        .map(|arr| arr.iter().filter_map(board_from_local_json).collect())
        .unwrap_or_default();
    let cards = root
        .get("cards")
        .and_then(Json::as_array)
        .map(|arr| arr.iter().filter_map(card_from_local_json).collect())
        .unwrap_or_default();
    Some((boards, cards))
}

/// Renders a deterministic, git-shareable project `boards.json` containing only shared fields.
///
/// Boards and cards are sorted by `id`; object keys are sorted by `BTreeMap`.
#[must_use]
pub fn render_project_file(
    boards: &[&Board],
    cards: &[Card],
    foreign_boards: &BTreeMap<String, Json>,
) -> String {
    let mut entries: Vec<(String, Json)> = Vec::new();
    let mut seen = HashSet::new();
    for b in boards {
        seen.insert(b.id.clone());
        let mut board_cards: Vec<&Card> = cards.iter().filter(|c| c.board_id == b.id).collect();
        board_cards.sort_by(|a, b| a.id.cmp(&b.id));
        let cards_json = Json::Array(board_cards.into_iter().map(card_to_shared_json).collect());
        entries.push((b.id.clone(), board_to_shared_json(b, cards_json)));
    }
    for (id, raw) in foreign_boards {
        if !seen.contains(id) {
            entries.push((id.clone(), raw.clone()));
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let root = Json::object([
        ("version", Json::Number(BOARDS_FILE_VERSION as f64)),
        (
            "boards",
            Json::Array(entries.into_iter().map(|(_, v)| v).collect()),
        ),
    ]);
    let mut text = root.write(0);
    text.push('\n');
    text
}

/// Parses a project `boards.json` (`.winc/boards.json` or `.alma/boards.json`).
#[must_use]
pub fn parse_project_file(raw: &str) -> Option<Vec<(Board, Vec<Card>, Json)>> {
    let root = Json::parse(raw)?;
    let arr = root.get("boards")?.as_array()?;
    let mut out = Vec::new();
    for item in arr {
        let id = get_str(item, "id")?;
        let name = get_str(item, "name")?;
        if id.is_empty() || name.is_empty() {
            continue;
        }
        let created_ms = get_u64_or_iso(item, "createdMs", "createdAt").unwrap_or(0);
        let updated_ms = get_u64_or_iso(item, "updatedMs", "updatedAt").unwrap_or(created_ms);
        let issue_sync = item.get("issues").and_then(issue_sync_from_json);
        let board = Board {
            id: id.clone(),
            name,
            cwd: None,
            agent: get_opt_str(item, "agent"),
            parallel: 0,
            last_parallel: DEFAULT_PARALLEL,
            project_dir: None,
            issue_sync,
            created_ms,
            updated_ms,
        };
        let cards = item
            .get("cards")
            .and_then(Json::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|cj| card_from_shared_json(cj, &id))
                    .collect()
            })
            .unwrap_or_default();
        out.push((board, cards, item.clone()));
    }
    Some(out)
}

/// Atomically writes `contents` to `path`, creating parent directories as needed.
///
/// # Errors
///
/// Returns an I/O error if directory creation, temp file write, sync, or rename fails.
pub fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let Some(parent) = path.parent() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent directory",
        ));
    };
    std::fs::create_dir_all(parent)?;
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("boards.json");
    let (tmp_path, mut tmp) = create_temporary(parent, name, false)?;
    if let Err(err) = tmp
        .write_all(contents.as_bytes())
        .and_then(|()| sync_file(&tmp))
    {
        drop(tmp);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(tmp);
    if let Err(err) = replace_file(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Returns `(mtime, len)` for `path` if it exists and is readable.
#[must_use]
pub fn file_stat(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    meta.is_file().then_some((meta.modified().ok(), meta.len()))
}

/// Merges a project directory's boards file into the in-memory vectors.
///
/// Returns `true` if any visible board or card changed.
pub fn merge_project_dir(
    dir: &Path,
    boards: &mut Vec<Board>,
    cards: &mut Vec<Card>,
    absent: &mut HashSet<String>,
    stamps: &mut HashMap<PathBuf, ProjectFileStamp>,
) -> bool {
    let winc_path = winc_project_file(dir);
    let alma_path = alma_project_file(dir);
    let (path, read_only_import) = if winc_path.is_file() {
        (winc_path, false)
    } else if alma_path.is_file() {
        (alma_path, true)
    } else {
        return false;
    };
    let Some((mtime, len)) = file_stat(&path) else {
        return false;
    };
    if let Some(prev) = stamps.get(dir)
        && prev.path == path
        && prev.mtime == mtime
        && prev.len == len
    {
        return false;
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return false;
    };
    let Some(parsed) = parse_project_file(&raw) else {
        stamps.insert(
            dir.to_path_buf(),
            ProjectFileStamp {
                path,
                mtime,
                len,
                read_only_import,
                broken: true,
                last_text: String::new(),
                foreign_boards: BTreeMap::new(),
            },
        );
        return false;
    };
    let mut changed = false;
    let mut seen_boards = HashSet::new();
    let mut seen_cards = HashSet::new();
    for (shared_b, shared_cards, _raw_json) in parsed {
        seen_boards.insert(shared_b.id.clone());
        let was_absent = absent.remove(&shared_b.id);
        changed |= was_absent;
        if let Some(existing) = boards.iter_mut().find(|b| b.id == shared_b.id) {
            if existing.name != shared_b.name {
                existing.name = shared_b.name;
                changed = true;
            }
            if existing.agent != shared_b.agent {
                existing.agent = shared_b.agent;
                changed = true;
            }
            if existing.updated_ms != shared_b.updated_ms {
                existing.updated_ms = shared_b.updated_ms;
                changed = true;
            }
            if !read_only_import {
                existing.project_dir = Some(dir.to_path_buf());
            }
            if existing.cwd.is_none() {
                existing.cwd = Some(dir.to_path_buf());
            }
            if let Some(incoming_sync) = shared_b.issue_sync {
                match &mut existing.issue_sync {
                    Some(cur) => {
                        if cur.repo != incoming_sync.repo
                            || cur.label != incoming_sync.label
                            || cur.close_on_done != incoming_sync.close_on_done
                            || cur.skip != incoming_sync.skip
                        {
                            cur.repo = incoming_sync.repo;
                            cur.label = incoming_sync.label;
                            cur.close_on_done = incoming_sync.close_on_done;
                            cur.skip = incoming_sync.skip;
                            changed = true;
                        }
                    }
                    None => {
                        existing.issue_sync = Some(incoming_sync);
                        changed = true;
                    }
                }
            }
        } else {
            // New board discovered from git: auto-run starts OFF on teammates' machines.
            let mut created = shared_b;
            created.cwd = Some(dir.to_path_buf());
            created.parallel = 0;
            created.last_parallel = DEFAULT_PARALLEL;
            created.project_dir = (!read_only_import).then(|| dir.to_path_buf());
            boards.push(created);
            changed = true;
        }
        for sc in shared_cards {
            seen_cards.insert(sc.id.clone());
            let was_card_absent = absent.remove(&sc.id);
            changed |= was_card_absent;
            if let Some(existing) = cards.iter_mut().find(|c| c.id == sc.id) {
                if existing.board_id != sc.board_id
                    || existing.title != sc.title
                    || existing.body != sc.body
                    || existing.column != sc.column
                    || existing.order != sc.order
                    || existing.agent != sc.agent
                    || existing.issue != sc.issue
                    || existing.updated_ms != sc.updated_ms
                {
                    existing.board_id = sc.board_id;
                    existing.title = sc.title;
                    existing.body = sc.body;
                    existing.column = sc.column;
                    existing.order = sc.order;
                    existing.agent = sc.agent;
                    existing.issue = sc.issue;
                    existing.updated_ms = sc.updated_ms;
                    if sc.started_ms.is_some() {
                        existing.started_ms = sc.started_ms;
                    }
                    if sc.finished_ms.is_some() {
                        existing.finished_ms = sc.finished_ms;
                    }
                    changed = true;
                }
            } else {
                cards.push(sc);
                changed = true;
            }
        }
    }
    // Hide boards/cards bound to this project dir that disappeared in the file (e.g. branch switch).
    if !read_only_import {
        for b in boards.iter() {
            if b.project_dir.as_deref() == Some(dir) && !seen_boards.contains(&b.id) {
                changed |= absent.insert(b.id.clone());
            }
        }
        for c in cards.iter() {
            if seen_boards.contains(&c.board_id) && !seen_cards.contains(&c.id) {
                changed |= absent.insert(c.id.clone());
            }
        }
    }
    stamps.insert(
        dir.to_path_buf(),
        ProjectFileStamp {
            path,
            mtime,
            len,
            read_only_import,
            broken: false,
            last_text: raw,
            foreign_boards: BTreeMap::new(),
        },
    );
    changed
}

fn board_to_shared_json(b: &Board, cards_json: Json) -> Json {
    let mut map = BTreeMap::new();
    map.insert("id".into(), Json::String(b.id.clone()));
    map.insert("name".into(), Json::String(b.name.clone()));
    if let Some(agent) = &b.agent {
        map.insert("agent".into(), Json::String(agent.clone()));
    }
    if let Some(sync) = &b.issue_sync {
        map.insert("issues".into(), issue_sync_to_json(sync, false));
    }
    map.insert("createdMs".into(), Json::Number(b.created_ms as f64));
    map.insert("updatedMs".into(), Json::Number(b.updated_ms as f64));
    map.insert("cards".into(), cards_json);
    Json::Object(map)
}

fn board_to_local_json(b: &Board) -> Json {
    let mut map = BTreeMap::new();
    map.insert("id".into(), Json::String(b.id.clone()));
    map.insert("name".into(), Json::String(b.name.clone()));
    if let Some(cwd) = &b.cwd {
        map.insert("cwd".into(), Json::String(cwd.to_string_lossy().into_owned()));
    }
    if let Some(agent) = &b.agent {
        map.insert("agent".into(), Json::String(agent.clone()));
    }
    map.insert("parallel".into(), Json::Number(f64::from(b.parallel)));
    map.insert(
        "lastParallel".into(),
        Json::Number(f64::from(b.last_parallel)),
    );
    if let Some(dir) = &b.project_dir {
        map.insert(
            "projectDir".into(),
            Json::String(dir.to_string_lossy().into_owned()),
        );
    }
    if let Some(sync) = &b.issue_sync {
        map.insert("issues".into(), issue_sync_to_json(sync, true));
    }
    map.insert("createdMs".into(), Json::Number(b.created_ms as f64));
    map.insert("updatedMs".into(), Json::Number(b.updated_ms as f64));
    Json::Object(map)
}

fn board_from_local_json(v: &Json) -> Option<Board> {
    let id = get_str(v, "id")?;
    let name = get_str(v, "name")?;
    let parallel = v
        .get("parallel")
        .and_then(Json::as_number)
        .map_or(DEFAULT_PARALLEL, |n| (n.round().clamp(0.0, f64::from(MAX_PARALLEL))) as u8);
    let last_parallel = v
        .get("lastParallel")
        .and_then(Json::as_number)
        .map_or(if parallel > 0 { parallel } else { DEFAULT_PARALLEL }, |n| {
            (n.round().clamp(1.0, f64::from(MAX_PARALLEL))) as u8
        });
    let created_ms = get_u64(v, "createdMs").unwrap_or(0);
    let updated_ms = get_u64(v, "updatedMs").unwrap_or(created_ms);
    Some(Board {
        id,
        name,
        cwd: get_opt_str(v, "cwd").map(PathBuf::from),
        agent: get_opt_str(v, "agent"),
        parallel,
        last_parallel,
        project_dir: get_opt_str(v, "projectDir").map(PathBuf::from),
        issue_sync: v.get("issues").and_then(issue_sync_from_json),
        created_ms,
        updated_ms,
    })
}

fn card_to_shared_json(c: &Card) -> Json {
    let mut map = BTreeMap::new();
    map.insert("id".into(), Json::String(c.id.clone()));
    map.insert("title".into(), Json::String(c.title.clone()));
    map.insert("body".into(), Json::String(c.body.clone()));
    map.insert("column".into(), Json::String(c.column.as_str().into()));
    map.insert("order".into(), Json::Number(c.order as f64));
    if let Some(agent) = &c.agent {
        map.insert("agent".into(), Json::String(agent.clone()));
    }
    if let Some(issue) = &c.issue {
        map.insert("issue".into(), issue_ref_to_json(issue));
    }
    map.insert("createdMs".into(), Json::Number(c.created_ms as f64));
    map.insert("updatedMs".into(), Json::Number(c.updated_ms as f64));
    if let Some(ms) = c.started_ms {
        map.insert("startedMs".into(), Json::Number(ms as f64));
    }
    if let Some(ms) = c.finished_ms {
        map.insert("finishedMs".into(), Json::Number(ms as f64));
    }
    Json::Object(map)
}

fn card_to_local_json(c: &Card) -> Json {
    let mut map = match card_to_shared_json(c) {
        Json::Object(m) => m,
        _ => BTreeMap::new(),
    };
    map.insert("boardId".into(), Json::String(c.board_id.clone()));
    if let Some(cwd) = &c.cwd {
        map.insert("cwd".into(), Json::String(cwd.to_string_lossy().into_owned()));
    }
    if let Some(chat) = &c.chat {
        map.insert(
            "chat".into(),
            Json::object([
                ("address", Json::String(chat.address.clone())),
                ("agent", Json::String(chat.agent.clone())),
                ("startedMs", Json::Number(chat.started_ms as f64)),
            ]),
        );
    }
    if let Some(reply) = &c.last_reply {
        map.insert("lastReply".into(), Json::String(reply.clone()));
    }
    if let Some(err) = &c.error {
        map.insert("error".into(), Json::String(err.clone()));
    }
    if c.tracked {
        map.insert("tracked".into(), Json::Bool(true));
    }
    if !c.history.is_empty() {
        map.insert(
            "history".into(),
            Json::Array(c.history.iter().map(event_to_json).collect()),
        );
    }
    Json::Object(map)
}

fn card_from_shared_json(v: &Json, board_id: &str) -> Option<Card> {
    let id = get_str(v, "id")?;
    let title = get_str(v, "title")?;
    let column = get_str(v, "column")
        .and_then(|s| Column::parse(&s))
        .unwrap_or(Column::Todo);
    let created_ms = get_u64_or_iso(v, "createdMs", "createdAt").unwrap_or(0);
    let updated_ms = get_u64_or_iso(v, "updatedMs", "updatedAt").unwrap_or(created_ms);
    Some(Card {
        id,
        board_id: board_id.to_owned(),
        title,
        body: get_str(v, "body").unwrap_or_default(),
        column,
        order: get_u64(v, "order").unwrap_or(0) as usize,
        cwd: None,
        agent: get_opt_str(v, "agent"),
        chat: None,
        last_reply: None,
        error: None,
        history: Vec::new(),
        issue: v.get("issue").and_then(issue_ref_from_json),
        tracked: false,
        created_ms,
        updated_ms,
        started_ms: get_u64_or_iso(v, "startedMs", "startedAt"),
        finished_ms: get_u64_or_iso(v, "finishedMs", "finishedAt"),
    })
}

fn card_from_local_json(v: &Json) -> Option<Card> {
    let board_id = get_str(v, "boardId")?;
    let mut card = card_from_shared_json(v, &board_id)?;
    card.cwd = get_opt_str(v, "cwd").map(PathBuf::from);
    card.chat = v.get("chat").and_then(|c| {
        Some(CardChat {
            address: get_str(c, "address")?,
            agent: get_str(c, "agent").unwrap_or_default(),
            started_ms: get_u64(c, "startedMs").unwrap_or(0),
        })
    });
    card.last_reply = get_opt_str(v, "lastReply");
    card.error = get_opt_str(v, "error");
    card.tracked = v.get("tracked").and_then(Json::as_bool).unwrap_or(false);
    card.history = v
        .get("history")
        .and_then(Json::as_array)
        .map(|arr| arr.iter().filter_map(event_from_json).collect())
        .unwrap_or_default();
    Some(card)
}

fn issue_sync_to_json(s: &IssueSyncConfig, include_error: bool) -> Json {
    let mut map = BTreeMap::new();
    map.insert("repo".into(), Json::String(s.repo.clone()));
    if let Some(label) = &s.label {
        map.insert("label".into(), Json::String(label.clone()));
    }
    map.insert("closeOnDone".into(), Json::Bool(s.close_on_done));
    if !s.skip.is_empty() {
        map.insert(
            "skip".into(),
            Json::Array(s.skip.iter().map(|n| Json::Number(*n as f64)).collect()),
        );
    }
    if include_error && let Some(err) = &s.last_error {
        map.insert("lastError".into(), Json::String(err.clone()));
    }
    Json::Object(map)
}

fn issue_sync_from_json(v: &Json) -> Option<IssueSyncConfig> {
    let repo = get_str(v, "repo")?;
    if repo.is_empty() {
        return None;
    }
    let close_on_done = v
        .get("closeOnDone")
        .or_else(|| v.get("close"))
        .and_then(Json::as_bool)
        .unwrap_or(true);
    let skip = v
        .get("skip")
        .and_then(Json::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Json::as_number)
                .map(|n| n.max(0.0) as u64)
                .collect()
        })
        .unwrap_or_default();
    Some(IssueSyncConfig {
        repo,
        label: get_opt_str(v, "label"),
        close_on_done,
        skip,
        last_error: get_opt_str(v, "lastError"),
    })
}

fn issue_ref_to_json(r: &IssueRef) -> Json {
    Json::object([
        ("repo", Json::String(r.repo.clone())),
        ("number", Json::Number(r.number as f64)),
        ("url", Json::String(r.url.clone())),
        ("closed", Json::Bool(r.closed)),
    ])
}

fn issue_ref_from_json(v: &Json) -> Option<IssueRef> {
    Some(IssueRef {
        repo: get_str(v, "repo")?,
        number: get_u64(v, "number")?,
        url: get_str(v, "url").unwrap_or_default(),
        closed: v.get("closed").and_then(Json::as_bool).unwrap_or(false),
    })
}

fn event_to_json(e: &CardEvent) -> Json {
    let mut map = BTreeMap::new();
    map.insert("atMs".into(), Json::Number(e.at_ms as f64));
    map.insert("kind".into(), Json::String(e.kind.as_str().into()));
    if let Some(from) = e.from {
        map.insert("from".into(), Json::String(from.as_str().into()));
    }
    if let Some(to) = e.to {
        map.insert("to".into(), Json::String(to.as_str().into()));
    }
    if let Some(addr) = &e.address {
        map.insert("address".into(), Json::String(addr.clone()));
    }
    if let Some(note) = &e.note {
        map.insert("note".into(), Json::String(note.clone()));
    }
    Json::Object(map)
}

fn event_from_json(v: &Json) -> Option<CardEvent> {
    Some(CardEvent {
        at_ms: get_u64(v, "atMs").unwrap_or(0),
        kind: get_str(v, "kind").and_then(|s| CardEventKind::parse(&s))?,
        from: get_str(v, "from").and_then(|s| Column::parse(&s)),
        to: get_str(v, "to").and_then(|s| Column::parse(&s)),
        address: get_opt_str(v, "address"),
        note: get_opt_str(v, "note"),
    })
}

fn get_str(v: &Json, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::to_owned)
}

fn get_opt_str(v: &Json, key: &str) -> Option<String> {
    v.get(key)
        .and_then(Json::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn get_u64(v: &Json, key: &str) -> Option<u64> {
    v.get(key)
        .and_then(Json::as_number)
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| n as u64)
}

/// Reads a numeric millisecond field, or returns `Some(0)` if only an Alma ISO string is present.
fn get_u64_or_iso(v: &Json, ms_key: &str, _iso_key: &str) -> Option<u64> {
    get_u64(v, ms_key)
}
