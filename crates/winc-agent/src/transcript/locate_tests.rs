use std::collections::HashMap;

use super::super::process::Files;
use super::super::tests::TempDir;
use super::*;

/// 2026-12-25T00:00:00Z。
const T0: i64 = 1_798_156_800_000;
const A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
const B: &str = "bbbbbbbb-2222-4222-8222-222222222222";

fn iso(at: i64) -> String {
    let s = (at - T0) / 1000;
    format!(
        "2026-12-25T{:02}:{:02}:{:02}.000Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

fn write(path: &Path, text: &str, at: i64) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    let time = UNIX_EPOCH + std::time::Duration::from_millis(at as u64);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

/// `(进程号, 父进程, 启动时刻, 命令行, 工作目录)`
fn procs(list: &[(u32, u32, i64, &str, &str)]) -> Procs {
    let mut out = Procs::default();
    for &(pid, parent, started, command, cwd) in list {
        out.list.push(Proc {
            pid,
            parent,
            started,
            command: command.into(),
        });
        out.files.insert(
            pid,
            Files {
                cwd: Some(cwd.into()),
                open: Vec::new(),
            },
        );
        out.env.insert(pid, String::new());
    }
    out
}

fn find(dir: &TempDir, agent: ChatAgent, pid: u32, procs: &mut Procs) -> Found {
    find_titled(dir, agent, pid, procs, "")
}

fn find_titled(dir: &TempDir, agent: ChatAgent, pid: u32, procs: &mut Procs, title: &str) -> Found {
    let places = Places {
        home: dir.0.clone(),
        claude: Vec::new(),
    };
    let front = Front {
        pid: Some(pid),
        cwd: "/repo".into(),
        title: title.into(),
    };
    places.locate_in(agent, &front, pid, procs)
}

fn id(found: &Found) -> &str {
    match found {
        Found::Session(s) => &s.id,
        Found::Fresh => "fresh",
        Found::Unsure => "unsure",
        Found::Gone => "gone",
    }
}

fn rollout(dir: &TempDir, id: &str, began: i64, written: i64, extra: &str) -> PathBuf {
    let path = dir.0.join(format!(
        ".codex/sessions/2026/12/25/rollout-2026-12-25T00-00-00-{id}.jsonl"
    ));
    let meta = format!(
        r#"{{"type":"session_meta","payload":{{"id":"{id}","cwd":"/repo","timestamp":"{}","originator":"codex-tui"{extra}}}}}"#,
        iso(began)
    );
    write(&path, &(meta + "\n"), written);
    path
}

#[test]
fn times_and_names() {
    assert_eq!(parse_time("2026-12-25T00:00:00Z"), Some(T0));
    assert_eq!(parse_time("2026-12-25T08:00:01.25+08:00"), Some(T0 + 1250));
    assert_eq!(
        parse_time("2024-02-29T00:00:00.123456Z"),
        Some(1_709_164_800_123)
    );
    assert_eq!(parse_time("昨天"), None);
    assert_eq!(
        percent_decode("%2FUsers%2Fme%2F%E4%B8%AD%zz"),
        "/Users/me/中%zz"
    );
}

#[test]
fn recognizes_the_program_behind_a_command_line() {
    use ChatAgent::*;
    for (agent, command) in [
        (Codex, "node --no-warnings /opt/homebrew/bin/codex --yolo"),
        (Codex, "/usr/lib/codex resume"),
        (Pi, "pi"),
        (Omp, "bun /Users/me/.bun/bin/omp -c"),
        (OpenCode, "/opt/.opencode --port 0"),
        (Grok, "grok"),
        (Antigravity, "/home/me/.local/bin/agy"),
    ] {
        assert!(runs(agent, command), "{command}");
    }
    for (agent, command) in [
        (Codex, "codex app-server --managed-daemon"),
        (Codex, "codex exec 跑测试"),
        (Codex, "vim codex"),
        (Pi, "pip install x"),
        (OpenCode, "opencode serve"),
        (Grok, "zsh"),
    ] {
        assert!(!runs(agent, command), "{command}");
    }
}

#[test]
fn codex_is_found_alone_in_its_folder() {
    let dir = TempDir::new("codex-alone");
    let mut ps = procs(&[
        (10, 1, T0, "node /bin/codex", "/repo"),
        (11, 10, T0, "/lib/codex", "/repo"),
        // 别的目录里的不算。
        (20, 1, T0, "codex", "/other"),
    ]);
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), "fresh");
    // 启动前就写完的会话、子 agent 和 `codex exec` 的会话都不是它的。
    rollout(&dir, A, T0 - 90_000, T0 - 60_000, "");
    rollout(
        &dir,
        "cccccccc-3333-4333-8333-333333333333",
        T0,
        T0 + 9000,
        r#","source":{"subagent":"review"}"#,
    );
    rollout(
        &dir,
        "dddddddd-4444-4444-8444-444444444444",
        T0,
        T0 + 9000,
        r#","source":"exec""#,
    );
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), "fresh");
    rollout(&dir, B, T0 + 1000, T0 + 5000, "");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), B);
    // 从列表里恢复了旧会话，之后写入的是它。
    rollout(&dir, A, T0 - 90_000, T0 + 60_000, "");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), A);
    // 前台换成别的程序。
    ps.list[0].command = "zsh".into();
    ps.list[1].command = "vim".into();
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), "gone");
}

#[test]
fn several_in_one_folder_are_never_mixed_up() {
    let dir = TempDir::new("codex-many");
    let minute = 60_000;
    let mut ps = procs(&[
        (10, 1, T0, "codex", "/repo"),
        (20, 1, T0 + 10 * minute, "codex", "/repo"),
    ]);
    // 各自启动时开始的会话各归各的。
    rollout(&dir, A, T0 + 1000, T0 + 20 * minute, "");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), A);
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 20, &mut ps)), "fresh");
    rollout(&dir, B, T0 + 10 * minute + 1000, T0 + 21 * minute, "");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), A);
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 20, &mut ps)), B);
    // 很久以后又开始一个新会话：不知道是谁的，两边都不猜。
    let c = "cccccccc-3333-4333-8333-333333333333";
    let path = rollout(&dir, c, T0 + 30 * minute, T0 + 31 * minute, "");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), "unsure");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 20, &mut ps)), "unsure");
    // 打开着的文件说明了是谁的。
    ps.files.get_mut(&20).unwrap().open.push(path);
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 20, &mut ps)), c);
    // 命令行里写明了会话。
    ps.list[0].command = format!("codex resume {A}");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), A);
}

#[test]
fn explicit_resume_beats_later_writes_in_the_same_directory() {
    let dir = TempDir::new("codex-resume");
    let mut ps = procs(&[(10, 1, T0, &format!("codex resume {A}"), "/repo")]);
    rollout(&dir, A, T0 - 90_000, T0 - 60_000, "");
    let path = rollout(&dir, B, T0 + 1000, T0 + 5000, "");
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), A);
    // 运行中切换会话后，实际打开的独立文件仍然优先。
    ps.files.get_mut(&10).unwrap().open.push(path);
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), B);
}

#[test]
fn codex_home_comes_from_the_process() {
    let dir = TempDir::new("codex-home");
    rollout(&dir, A, T0 + 1000, T0 + 2000, "");
    std::fs::rename(dir.0.join(".codex"), dir.0.join("elsewhere")).unwrap();
    let mut ps = procs(&[(10, 1, T0, "codex", "/repo")]);
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), "fresh");
    let home = dir.0.join("elsewhere");
    ps.env = HashMap::from([(10, format!("A=1\0CODEX_HOME={}\0", home.display()))]);
    assert_eq!(id(&find(&dir, ChatAgent::Codex, 10, &mut ps)), A);
}

#[test]
fn pi_omp_and_grok_sessions_match_by_folder() {
    let dir = TempDir::new("pi");
    let line = |id: &str, cwd: &str| {
        format!(
            "{{\"type\":\"session\",\"id\":\"{id}\",\"timestamp\":\"{}\",\"cwd\":\"{cwd}\"}}\n",
            iso(T0 + 1000)
        )
    };
    for (own, agent, id_) in [(".pi", ChatAgent::Pi, A), (".omp", ChatAgent::Omp, B)] {
        let sessions = dir.0.join(own).join("agent/sessions");
        write(
            &sessions.join(format!("--repo--/x_{id_}.jsonl")),
            &line(id_, "/repo"),
            T0 + 2000,
        );
        write(
            &sessions.join("--b--/x_other.jsonl"),
            &line("other-id-000", "/b"),
            T0 + 9000,
        );
        let mut ps = procs(&[(10, 1, T0, agent.programs()[0], "/repo")]);
        assert_eq!(id(&find(&dir, agent, 10, &mut ps)), id_);
    }

    let session = dir.0.join(".grok/sessions/%2Frepo").join(A);
    write(&session.join("chat_history.jsonl"), "", T0 + 5000);
    write(
        &session.join("summary.json"),
        &format!(r#"{{"created_at":"{}"}}"#, iso(T0 + 1000)),
        T0,
    );
    let mut ps = procs(&[(10, 1, T0, "grok", "/repo")]);
    let found = find(&dir, ChatAgent::Grok, 10, &mut ps);
    assert_eq!(id(&found), A);
}

#[test]
fn antigravity_follows_the_lock_it_holds() {
    let dir = TempDir::new("agy");
    let root = dir.0.join(".gemini/antigravity-cli");
    let mut ps = procs(&[(10, 1, T0, "agy", "/repo")]);
    assert_eq!(
        id(&find(&dir, ChatAgent::Antigravity, 10, &mut ps)),
        "fresh"
    );
    for (id_, at) in [(A, T0), (B, T0 + 1000)] {
        let lock = root.join(format!("presence/{id_}.lock"));
        write(&lock, "", at);
        ps.files.get_mut(&10).unwrap().open.push(lock);
    }
    // 只有数据库时读数据库，有了文件就读文件。
    let db = root.join(format!("conversations/{B}.db"));
    write(&db, "", T0);
    let found = find(&dir, ChatAgent::Antigravity, 10, &mut ps);
    assert_eq!(id(&found), B);
    assert!(matches!(&found, Found::Session(s) if s.path == db));
    let file = root.join(format!("brain/{B}/.system_generated/logs/transcript.jsonl"));
    write(&file, "", T0);
    let found = find(&dir, ChatAgent::Antigravity, 10, &mut ps);
    assert!(matches!(found, Found::Session(s) if s.path == file));
}

#[test]
fn opencode_follows_the_terminal_title() {
    let dir = TempDir::new("opencode-find");
    let db = dir.0.join(".local/share/opencode/opencode.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch(&format!(
            "CREATE TABLE session (id, parent_id, directory, title, time_created, time_updated, time_archived);
             INSERT INTO session VALUES
               ('ses_aaaaaaaaaaaa', NULL, '/repo', '修复启动卡顿', {t}, {t} + 5000, NULL),
               ('ses_bbbbbbbbbbbb', NULL, '/repo', '写发布说明', {t}, {t} + 9000, NULL),
               ('ses_cccccccccccc', 'ses_aaaaaaaaaaaa', '/repo', '子任务', {t}, {t} + 99000, NULL),
               ('ses_dddddddddddd', NULL, '/b', '别处', {t}, {t} + 99000, NULL);",
            t = T0
        ))
        .unwrap();
    let agent = ChatAgent::OpenCode;
    let mut ps = procs(&[(10, 1, T0, "opencode", "/repo")]);
    assert_eq!(id(&find(&dir, agent, 10, &mut ps)), "ses_bbbbbbbbbbbb");
    let titled = find_titled(&dir, agent, 10, &mut ps, "OC | 修复启动…");
    assert_eq!(id(&titled), "ses_aaaaaaaaaaaa");
    // 两个 OpenCode 同时启动时只能靠标题。
    let mut ps = procs(&[
        (10, 1, T0, "opencode", "/repo"),
        (20, 1, T0, "opencode", "/repo"),
    ]);
    ps.files.get_mut(&10).unwrap().open.push(db.clone());
    ps.files.get_mut(&20).unwrap().open.push(db);
    assert_eq!(id(&find(&dir, agent, 10, &mut ps)), "unsure");
    assert_eq!(id(&find(&dir, agent, 20, &mut ps)), "unsure");
    let titled = find_titled(&dir, agent, 10, &mut ps, "OC | 写发布说明");
    assert_eq!(id(&titled), "ses_bbbbbbbbbbbb");
}
