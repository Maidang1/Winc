use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Registry, Status, Terminal};

use super::context::{BOARD_CONTEXT_MARKER, build_card_task, split_board_context};
use super::engine::{BoardAction, BoardStore};
use super::issues::{RemoteIssue, parse_github_remote_url};
use super::model::{
    Column, DEFAULT_PARALLEL, IssueSyncConfig, SETTLE_MS, card_needs_you, fallback_title_from_body,
};
use super::store::{alma_project_file, winc_project_file};

fn make_term(addr: &str, cwd: &str, app: &str, state: &str, msg: Option<&str>) -> Terminal {
    Terminal {
        address: addr.into(),
        parent: None,
        name: None,
        argv: vec![app.into()],
        cwd: PathBuf::from(cwd),
        foreground: None,
        title: format!("{app} task"),
        reported: true,
        status: Some(Status {
            app: Some(app.into()),
            state: state.into(),
            kind: (state == "blocked").then_some(crate::Kind::Permission),
            title: Some(format!("working on {addr}")),
            msg: msg.map(str::to_owned),
        }),
        status_ms: Some(1_000),
        created_ms: 1_000,
        live: true,
        exit_code: None,
        turn: 1,
    }
}

fn temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("winc_board_test_{label}_{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn fallback_title_and_context_folding() {
    assert_eq!(
        fallback_title_from_body("\n  Fix   the login timeout  \nMore details"),
        "Fix the login timeout"
    );
    let mut store = BoardStore::in_memory();
    let bid = store
        .create_board("Demo", Some(PathBuf::from("/repo")), Some("claude".into()), 0, None, None, 100)
        .unwrap();
    let (cid1, _) = store
        .add_card(&bid, "", "Ship Kanban boards\nwith auto-run", Column::Todo, None, None, 101)
        .unwrap();
    let (cid2, _) = store
        .add_card(&bid, "Sibling task", "Other work", Column::Todo, None, None, 102)
        .unwrap();
    let board = store.board(&bid).unwrap();
    let c1 = store.card(&cid1).unwrap();
    let c2 = store.card(&cid2).unwrap();
    assert_eq!(c1.title, "Ship Kanban boards");
    let prompt = build_card_task(board, c1, &[c1, c2]);
    assert!(prompt.contains(BOARD_CONTEXT_MARKER));
    assert!(prompt.contains("Sibling task"));
    let (task, ctx) = split_board_context(&prompt);
    assert_eq!(task, "Ship Kanban boards\n\nShip Kanban boards\nwith auto-run");
    assert!(ctx.unwrap().starts_with("[Board context]"));

    let crlf = "Do thing\r\n\r\n---\r\n[Board context]\r\nCard: c_1";
    let (t2, c2_ctx) = split_board_context(crlf);
    assert_eq!(t2, "Do thing");
    assert!(c2_ctx.unwrap().contains("Card: c_1"));
}

#[test]
fn move_to_doing_starts_and_error_rolls_back() {
    let mut store = BoardStore::in_memory();
    let reg = Registry::new();
    let bid = store
        .create_board("Main", Some(PathBuf::from("/app")), Some("codex".into()), 0, None, None, 10)
        .unwrap();
    let (cid, actions) = store
        .add_card(&bid, "Fix bug", "details", Column::Todo, None, None, 11)
        .unwrap();
    assert!(actions.is_empty());

    let actions = store
        .move_card(&cid, Column::Doing, None, &reg, true, 20)
        .unwrap();
    assert!(matches!(
        actions.as_slice(),
        [BoardAction::StartCard { card_id, .. }] if card_id == &cid
    ));
    assert!(store.is_starting(&cid));

    store.on_start_err(&cid, "hc offline", 30);
    let card = store.card(&cid).unwrap();
    assert_eq!(card.column, Column::Todo);
    assert_eq!(card.error.as_deref(), Some("hc offline"));
    assert!(!store.is_starting(&cid));
}

#[test]
fn settle_timer_resume_and_blocked_needs_you() {
    let mut store = BoardStore::in_memory();
    let mut reg = Registry::new();
    let bid = store
        .create_board("Flow", Some(PathBuf::from("/app")), None, 0, None, None, 0)
        .unwrap();
    let (cid, _) = store
        .add_card(&bid, "Task", "body", Column::Doing, None, None, 1)
        .unwrap();
    store.on_start_ok(&cid, "t1", "claude", 2);

    // Blocked keeps card in Doing with needs_you = true.
    reg.replace(vec![make_term("t1", "/app", "claude", "blocked", None)], 1);
    assert!(card_needs_you(store.card(&cid).unwrap(), &reg, true));
    let (changed, _) = store.reconcile(&reg, true, 10_000);
    assert!(!changed);
    assert_eq!(store.card(&cid).unwrap().column, Column::Doing);

    // Stopping starts the 4 s settle timer.
    reg.replace(
        vec![make_term("t1", "/app", "claude", "done", Some("All tests pass"))],
        2,
    );
    let (changed, _) = store.reconcile(&reg, true, 10_000);
    assert!(!changed);
    assert!(store.has_pending_settle());
    assert_eq!(store.card(&cid).unwrap().column, Column::Doing);

    // Before 4 s, still in Doing.
    let (changed, _) = store.reconcile(&reg, true, 10_000 + SETTLE_MS - 1);
    assert!(!changed);

    // At 4 s, moves to Review with last_reply.
    let (changed, _) = store.reconcile(&reg, true, 10_000 + SETTLE_MS);
    assert!(changed);
    let card = store.card(&cid).unwrap();
    assert_eq!(card.column, Column::Review);
    assert_eq!(card.last_reply.as_deref(), Some("All tests pass"));

    // Working again resumes Review -> Doing.
    reg.replace(vec![make_term("t1", "/app", "claude", "working", None)], 3);
    let (changed, _) = store.reconcile(&reg, true, 20_000);
    assert!(changed);
    assert_eq!(store.card(&cid).unwrap().column, Column::Doing);
}

#[test]
fn auto_run_respects_parallel_cap_and_skips_errored_cards() {
    let mut store = BoardStore::in_memory();
    let bid = store
        .create_board("Auto", None, Some("claude".into()), 2, None, None, 0)
        .unwrap();
    let (c1, a1) = store
        .add_card(&bid, "One", "", Column::Todo, None, None, 1)
        .unwrap();
    let (c2, a2) = store
        .add_card(&bid, "Two", "", Column::Todo, None, None, 2)
        .unwrap();
    let (c3, a3) = store
        .add_card(&bid, "Three", "", Column::Todo, None, None, 3)
        .unwrap();
    assert_eq!(a1.len(), 1);
    assert_eq!(a2.len(), 1);
    assert!(a3.is_empty());
    assert_eq!(store.card(&c1).unwrap().column, Column::Doing);
    assert_eq!(store.card(&c2).unwrap().column, Column::Doing);
    assert_eq!(store.card(&c3).unwrap().column, Column::Todo);

    // Failing c1 rolls it back to Todo with error, so c3 starts instead of retrying c1.
    store.on_start_err(&c1, "boom", 10);
    let (_, actions) = store.reconcile(&Registry::new(), true, 11);
    assert!(matches!(
        actions.as_slice(),
        [BoardAction::StartCard { card_id, .. }] if card_id == &c3
    ));
}

#[test]
fn gather_is_idempotent_and_maps_status_columns() {
    let mut store = BoardStore::in_memory();
    let mut reg = Registry::new();
    reg.replace(
        vec![
            make_term("t1", "/repo", "claude", "working", None),
            make_term("t2", "/repo", "codex", "done", None),
            make_term("remote/t3", "/repo", "claude", "working", None),
        ],
        1,
    );
    let bid = store
        .create_board("G", Some(PathBuf::from("/repo")), None, 0, None, None, 0)
        .unwrap();
    assert_eq!(store.gather(&bid, &reg, None, 100), 2);
    assert_eq!(store.cards_in(&bid, Column::Doing).len(), 1);
    assert_eq!(store.cards_in(&bid, Column::Review).len(), 1);
    assert_eq!(store.gather(&bid, &reg, None, 200), 0);
}

#[test]
fn project_file_roundtrip_branch_hide_and_alma_import() {
    let dir = temp_dir("proj");
    let local_file = dir.join("local_boards.json");
    let mut s1 = BoardStore::load(Some(local_file.clone()));
    let bid = s1
        .create_board(
            "Shared",
            Some(dir.clone()),
            Some("claude".into()),
            DEFAULT_PARALLEL,
            Some(dir.clone()),
            None,
            100,
        )
        .unwrap();
    let (cid, _) = s1
        .add_card(&bid, "Card A", "body", Column::Todo, None, None, 101)
        .unwrap();
    s1.on_start_ok(&cid, "t9", "claude", 102);

    let proj_path = winc_project_file(&dir);
    assert!(proj_path.is_file());
    let shared_text = std::fs::read_to_string(&proj_path).unwrap();
    // Machine-local fields must never leak into the git-shared file.
    assert!(!shared_text.contains("parallel"));
    assert!(!shared_text.contains("t9"));

    // Teammate discovers the board with auto-run OFF (parallel == 0);
    // Card A was auto-started into Doing when added on s1.
    let mut s2 = BoardStore::in_memory();
    assert!(s2.sync_project_dir(&dir));
    let imported = s2.board(&bid).unwrap();
    assert_eq!(imported.parallel, 0);
    assert_eq!(s2.cards_in(&bid, Column::Doing).len(), 1);

    // Branch switch removes the card from project file -> hidden, not deleted.
    std::fs::write(
        &proj_path,
        format!("{{\"boards\":[{{\"cards\":[],\"createdMs\":100,\"id\":\"{bid}\",\"name\":\"Shared\",\"updatedMs\":200}}],\"version\":1}}\n"),
    )
    .unwrap();
    assert!(s1.sync_project_dir(&dir));
    assert!(s1.card(&cid).is_none());

    // Alma .alma/boards.json read-only import.
    let alma_dir = temp_dir("alma");
    let alma_path = alma_project_file(&alma_dir);
    std::fs::create_dir_all(alma_path.parent().unwrap()).unwrap();
    std::fs::write(
        &alma_path,
        "{\"version\":1,\"boards\":[{\"id\":\"b_alma1\",\"name\":\"Alma Board\",\"cards\":[{\"id\":\"c_alma1\",\"title\":\"From Alma\",\"body\":\"hi\",\"column\":\"review\",\"order\":0}]}]}\n",
    )
    .unwrap();
    let mut s3 = BoardStore::in_memory();
    assert!(s3.sync_project_dir(&alma_dir));
    assert_eq!(s3.board("b_alma1").unwrap().name, "Alma Board");
    assert_eq!(s3.cards_in("b_alma1", Column::Review).len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&alma_dir);
}

#[test]
fn github_remote_parsing_and_issue_sync_skip() {
    assert_eq!(
        parse_github_remote_url("https://github.com/DEEIX-AI/Winc.git").as_deref(),
        Some("DEEIX-AI/Winc")
    );
    assert_eq!(
        parse_github_remote_url("git@github.com:yetone/alma.git").as_deref(),
        Some("yetone/alma")
    );
    assert_eq!(parse_github_remote_url("https://gitlab.com/a/b.git"), None);

    let mut store = BoardStore::in_memory();
    let bid = store
        .create_board(
            "GH",
            Some(PathBuf::from("/repo")),
            None,
            0,
            None,
            Some(IssueSyncConfig {
                repo: "DEEIX-AI/Winc".into(),
                label: None,
                close_on_done: true,
                skip: Vec::new(),
                last_error: None,
            }),
            0,
        )
        .unwrap();
    let issues = vec![RemoteIssue {
        number: 42,
        title: "Add boards".into(),
        body: "Port from Alma".into(),
        url: "https://github.com/DEEIX-AI/Winc/issues/42".into(),
        closed: false,
    }];
    let (changed, _) = store.apply_github_issues(&bid, "DEEIX-AI/Winc", &issues, 10);
    assert!(changed);
    let cid = store.cards_in(&bid, Column::Todo)[0].id.clone();

    // Deleting a synced issue card adds it to `skip`, so next sync does not recreate it.
    assert!(store.delete_card(&cid));
    let (changed, _) = store.apply_github_issues(&bid, "DEEIX-AI/Winc", &issues, 20);
    assert!(!changed);
    assert!(store.cards_in(&bid, Column::Todo).is_empty());
}
