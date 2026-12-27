use std::path::PathBuf;

use super::super::tests::{TempDir, items, user};
use super::super::{ChatAgent, Session};
use std::sync::Arc;

use super::*;

const DONE: ToolState = ToolState::Done;
const FAILED: ToolState = ToolState::Failed;
const RUNNING: ToolState = ToolState::Running;

fn tool_item(name: &str, detail: &str, state: ToolState) -> ChatItem {
    ChatItem::Tool {
        name: name.into(),
        detail: detail.into(),
        state,
    }
}

fn reply(text: &str) -> ChatItem {
    ChatItem::Assistant(text.into())
}

fn open(agent: ChatAgent, id: &str, path: PathBuf) -> Transcript {
    Transcript::new(Session {
        agent,
        id: id.into(),
        path,
    })
}

fn read(agent: ChatAgent, name: &str, lines: &[&str]) -> Vec<ChatItem> {
    let dir = TempDir::new(name);
    let path = dir.0.join("a.jsonl");
    std::fs::write(&path, lines.join("\n") + "\n").unwrap();
    let mut t = open(agent, "x", path);
    t.poll().unwrap();
    items(&t)
}

#[test]
fn codex_rollout() {
    let found = read(
        ChatAgent::Codex,
        "codex",
        &[
            r#"{"type":"session_meta","payload":{"id":"x"}}"#,
            r##"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"# AGENTS.md instructions for /repo"}]}}"##,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n</environment_context>"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"developer","content":[{"type":"input_text","text":"规则"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"跑测试"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"跑测试"}}"#,
            r#"{"type":"response_item","payload":{"type":"reasoning","summary":[]}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"1","arguments":"{\"cmd\":\"cargo test\"}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"1","output":"Chunk ID: 1\nProcess exited with code 101\nOutput:\n"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"2","arguments":"{\"command\":[\"bash\",\"-lc\",\"ls\"]}"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"2","output":"{\"output\":\"\",\"metadata\":{\"exit_code\":0}}"}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"apply_patch","call_id":"3","input":"*** Begin Patch\n*** Update File: src/a.rs\n"}}"#,
            r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"4","input":"const r = await tools.exec_command({cmd: \"git status\"});"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"好了<oai-mem-citation>x</oai-mem-citation>"}]}}"#,
            r#"{"type":"event_msg","payload":{"type":"turn_aborted"}}"#,
            r#"{"type":"compacted","payload":{"message":""}}"#,
        ],
    );
    let expected = [
        user("跑测试"),
        tool_item("Bash", "cargo test", FAILED),
        tool_item("Bash", "ls", DONE),
        tool_item("Edit", "src/a.rs", FAILED),
        tool_item("Bash", "git status", FAILED),
        reply("好了"),
        ChatItem::Interrupted,
        ChatItem::Compacted,
    ];
    assert_eq!(found, expected);
}

#[test]
fn codex_preserves_markup_in_user_messages() {
    let found = read(
        ChatAgent::Codex,
        "codex-markup",
        &[
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<div>示例</div> 帮我改样式"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<task>继续</task>"}]}}"#,
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>cwd</environment_context>"}]}}"#,
        ],
    );
    assert_eq!(
        found,
        [
            user("<div>示例</div> 帮我改样式"),
            user("<task>继续</task>")
        ]
    );
}

#[test]
fn pi_session() {
    let found = read(
        ChatAgent::Omp,
        "pi-format",
        &[
            r#"{"type":"session","id":"x","cwd":"/repo"}"#,
            r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"看看"}]}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[{"type":"thinking","thinking":"嗯"},{"type":"text","text":"好"},{"type":"toolCall","id":"1","name":"read","arguments":{"path":"a.rs"}},{"type":"toolCall","id":"2","name":"edit","arguments":{"input":"[src/b.rs#A1]\n+x"}}]}}"#,
            r#"{"type":"message","message":{"role":"toolResult","toolCallId":"1","isError":false,"content":[]}}"#,
            r#"{"type":"message","message":{"role":"bashExecution","command":"ls","exitCode":1}}"#,
            r#"{"type":"message","message":{"role":"assistant","content":[],"stopReason":"error","errorMessage":"429 rate limit\n…"}}"#,
            r#"{"type":"compaction"}"#,
        ],
    );
    let expected = [
        user("看看"),
        ChatItem::Thinking("嗯".into()),
        reply("好"),
        tool_item("Read", "a.rs", DONE),
        tool_item("Edit", "src/b.rs", RUNNING),
        tool_item("Bash", "ls", FAILED),
        ChatItem::Error("429 rate limit".into()),
        ChatItem::Compacted,
    ];
    assert_eq!(found, expected);
}

#[test]
fn grok_history() {
    let found = read(
        ChatAgent::Grok,
        "grok",
        &[
            r#"{"type":"system","content":"x"}"#,
            r#"{"type":"user","content":"<user_info>\nmac\n</user_info>"}"#,
            r#"{"type":"user","content":"提醒","synthetic_reason":"skills"}"#,
            r#"{"type":"user","content":[{"type":"text","text":"<user_query>\n你好\n</user_query>"}]}"#,
            r#"{"type":"assistant","content":"在","tool_calls":[{"id":"1","name":"run_terminal_command","arguments":"{\"command\":\"ls\"}"},{"id":"2","function":{"name":"grep","arguments":"{\"pattern\":\"x\"}"}}]}"#,
            r#"{"type":"tool_result","tool_call_id":"1","content":"ok"}"#,
            r#"{"type":"tool_result","tool_call_id":"2","content":"no","is_error":true}"#,
        ],
    );
    let expected = [
        user("你好"),
        reply("在"),
        tool_item("Bash", "ls", DONE),
        tool_item("Grep", "x", FAILED),
    ];
    assert_eq!(found, expected);
}

const STEPS: [&str; 6] = [
    r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\n看看\n</USER_REQUEST>\n<ADDITIONAL_METADATA>x</ADDITIONAL_METADATA>"}"#,
    r#"{"step_index":1,"type":"PLANNER_RESPONSE","content":"好","tool_calls":[{"name":"run_command","args":{"CommandLine":"\"ls\"","WaitMs":"100"}},{"name":"view_file","args":{"AbsolutePath":"\"/a.rs\""}}]}"#,
    r#"{"step_index":2,"type":"GENERIC","status":"DONE"}"#,
    r#"{"step_index":3,"type":"GENERIC","status":"ERROR"}"#,
    r#"{"step_index":4,"type":"SYSTEM_MESSAGE","content":"x"}"#,
    r#"{"step_index":5,"type":"ERROR_MESSAGE","error":"额度用完"}"#,
];

#[test]
fn antigravity_steps_and_rewind() {
    let mut expected = vec![
        user("看看"),
        reply("好"),
        tool_item("Bash", "ls", DONE),
        tool_item("Read", "/a.rs", FAILED),
        ChatItem::Error("额度用完".into()),
    ];
    assert_eq!(read(ChatAgent::Antigravity, "agy-steps", &STEPS), expected);
    // 回退到第 5 步重新开始：原来的第 5 步作废。
    let again = r#"{"step_index":5,"type":"USER_INPUT","content":"换个办法"}"#;
    let lines: Vec<&str> = STEPS.into_iter().chain([again]).collect();
    expected[4] = user("换个办法");
    assert_eq!(read(ChatAgent::Antigravity, "agy-rewind", &lines), expected);
}

/// 一个带长度的 protobuf 字段。
fn pb(number: u64, value: &[u8]) -> Vec<u8> {
    fn varint(mut n: u64, out: &mut Vec<u8>) {
        while n >= 0x80 {
            out.push(n as u8 | 0x80);
            n >>= 7;
        }
        out.push(n as u8);
    }
    let mut out = Vec::new();
    varint(number * 8 + 2, &mut out);
    varint(value.len() as u64, &mut out);
    out.extend(value);
    out
}

#[test]
fn antigravity_history_comes_from_the_database() {
    let dir = TempDir::new("agy-db");
    std::fs::create_dir_all(dir.0.join("conversations")).unwrap();
    let logs = dir.0.join("brain/x/.system_generated/logs");
    std::fs::create_dir_all(&logs).unwrap();
    let db = dir.0.join("conversations/x.db");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch("CREATE TABLE steps (idx, step_type, step_payload)")
        .unwrap();
    let call = [pb(2, b"run_command"), pb(3, br#"{"CommandLine":"ls"}"#)].concat();
    let rows = [
        (
            0,
            14,
            [vec![8, 1], pb(19, &pb(2, "看看".as_bytes()))].concat(),
        ),
        (
            1,
            15,
            pb(20, &[pb(1, "好".as_bytes()), pb(7, &call)].concat()),
        ),
        (2, 132, Vec::new()),
        (3, 99, Vec::new()),
        (4, 17, pb(24, &pb(3, &pb(1, "额度用完".as_bytes())))),
    ];
    for (index, kind, payload) in rows {
        let sql = "INSERT INTO steps VALUES (?1, ?2, ?3)";
        connection
            .execute(sql, rusqlite::params![index, kind, payload])
            .unwrap();
    }
    let mut expected = vec![
        user("看看"),
        reply("好"),
        tool_item("Bash", "ls", DONE),
        ChatItem::Error("额度用完".into()),
    ];
    let mut t = open(ChatAgent::Antigravity, "x", db);
    assert!(t.poll().unwrap());
    assert_eq!(items(&t), expected);
    assert!(!t.poll().unwrap());

    // 文件从第 5 步写起：前面的由数据库补上，不重复。
    let file = logs.join("transcript.jsonl");
    let line = r#"{"step_index":5,"type":"USER_INPUT","content":"继续"}"#;
    std::fs::write(&file, format!("{line}\n")).unwrap();
    let mut t = open(ChatAgent::Antigravity, "x", file);
    assert!(t.poll().unwrap());
    expected.push(user("继续"));
    assert_eq!(items(&t), expected);
}

#[test]
fn opencode_messages_update_in_place() {
    let dir = TempDir::new("opencode");
    let db = dir.0.join("opencode.db");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch(
            r#"CREATE TABLE message (id, session_id, time_created, data);
               CREATE TABLE part (id, message_id, session_id, data);
               INSERT INTO message VALUES
                 ('m1', 's', 1, '{"role":"user"}'),
                 ('m2', 's', 2, '{"role":"assistant"}'),
                 ('m9', 'other', 3, '{"role":"user"}');
               INSERT INTO part VALUES
                 ('p1', 'm1', 's', '{"type":"text","text":"看看"}'),
                 ('p2', 'm1', 's', '{"type":"text","text":"附加","synthetic":true}'),
                 ('p3', 'm2', 's', '{"type":"text","text":"好"}'),
                 ('p4', 'm2', 's', '{"type":"tool","tool":"bash","callID":"1","state":{"status":"running","input":{"command":"ls"}}}');"#,
        )
        .unwrap();
    let mut t = open(ChatAgent::OpenCode, "s", db);
    assert!(t.poll().unwrap());
    assert_eq!(
        items(&t),
        [user("看看"), reply("好"), tool_item("Bash", "ls", RUNNING)]
    );
    assert_eq!(t.item_metas()[0].id.as_deref(), Some("m1"));
    assert_eq!(t.item_metas()[0].timestamp_ms, Some(1));
    assert_eq!(t.item_metas()[0].activity_after_ms, Some(2));
    let before = t.items().to_vec();
    assert!(!t.poll().unwrap());

    connection
        .execute_batch(
            r#"UPDATE part SET data = '{"type":"tool","tool":"bash","state":{"status":"completed","input":{"command":"ls"},"metadata":{"exit":2}}}' WHERE id = 'p4';
               INSERT INTO message VALUES ('m3', 's', 4, '{"role":"assistant","error":{"name":"MessageAbortedError"}}');"#,
        )
        .unwrap();
    assert!(t.poll().unwrap());
    assert_eq!(
        items(&t)[2..],
        [tool_item("Bash", "ls", FAILED), ChatItem::Interrupted]
    );
    assert!(Arc::ptr_eq(&before[0], &t.items()[0]) && Arc::ptr_eq(&before[1], &t.items()[1]));
}

#[test]
fn opencode_two_tables() {
    let dir = TempDir::new("opencode2");
    let db = dir.0.join("opencode.db");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch(
            r#"CREATE TABLE session_message (id, session_id, seq, type, data);
               CREATE TABLE session_part (session_id, message_id, ordinal, type, call_id, data);
               INSERT INTO session_message VALUES
                 ('m1', 's', 1, 'user', '{"text":"看看","files":[{"name":"a.png"}]}'),
                 ('m2', 's', 2, 'assistant', '{"content":[{"type":"text","text":"内联"}],"error":{"message":"超时"}}');
               INSERT INTO session_part VALUES
                 ('s', 'm2', 0, 'tool', '1', '{"name":"read","state":{"status":"completed","input":{"path":"a.rs"}}}');"#,
        )
        .unwrap();
    let mut t = open(ChatAgent::OpenCode, "s", db);
    assert!(t.poll().unwrap());
    let expected = [
        user("看看\n[a.png]"),
        tool_item("Read", "a.rs", DONE),
        reply("内联"),
        ChatItem::Error("超时".into()),
    ];
    assert_eq!(items(&t), expected);
}

#[test]
fn extracts_meta_and_thinking_across_agents() {
    use super::super::{TranscriptMeta, format_model_name, format_tokens};

    assert_eq!(format_model_name("claude-opus-4-6-20260101"), "Opus 4.6");
    assert_eq!(format_model_name("claude-sonnet-4-5"), "Sonnet 4.5");
    assert_eq!(format_model_name("gemini-4-neon-xhigh"), "Gemini 4 Neon");
    assert_eq!(
        format_model_name("ark-connector/deepseek-v4.1-flash-1214"),
        "DeepSeek v4.1 Flash 1214"
    );
    assert_eq!(format_model_name("gpt-5.4"), "GPT-5.4");
    assert_eq!(format_tokens(850), "850");
    assert_eq!(format_tokens(1500), "1.5k");
    assert_eq!(format_tokens(2000), "2k");
    assert_eq!(format_tokens(320_410), "320k");
    assert_eq!(format_tokens(1_250_000), "1.2M");
    assert_eq!(format_tokens(1_260_000), "1.3M");

    // Codex
    let dir = TempDir::new("codex-meta");
    let path = dir.0.join("c.jsonl");
    std::fs::write(
        &path,
        [
            r#"{"type":"turn_context","payload":{"model":"gpt-5.4","effort":"high","approval_policy":"never","sandbox_policy":{"type":"danger-full-access"}}}"#,
            r#"{"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":42000},"model_context_window":200000}}}"#,
            r#"{"type":"response_item","payload":{"type":"reasoning","summary":[{"text":"先查一下"}]}}"#,
            r#"{"type":"compacted","payload":{}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let mut t = open(ChatAgent::Codex, "c", path);
    assert!(t.poll().unwrap());
    assert_eq!(
        t.meta(),
        &TranscriptMeta {
            model: Some("gpt-5.4".into()),
            effort: Some("high".into()),
            permission: Some("bypassPermissions".into()),
            context_tokens: None,
            context_window: Some(200_000),
        }
    );
    assert_eq!(
        items(&t),
        [ChatItem::Thinking("先查一下".into()), ChatItem::Compacted]
    );

    // Antigravity
    let dir = TempDir::new("agy-meta");
    let path = dir.0.join("a.jsonl");
    std::fs::write(
        &path,
        [
            r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\n\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\n- /tmp/.user_uploaded/shot.jpg\n</ADDITIONAL_METADATA>"}"#,
            r#"{"step_index":1,"type":"PLANNER_RESPONSE","model":"gemini-4-neon-xhigh","input_tokens":10000,"cache_read_tokens":310000,"thinking":"分析截图","content":"收到"}"#,
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let mut t = open(ChatAgent::Antigravity, "a", path);
    assert!(t.poll().unwrap());
    assert_eq!(
        t.meta(),
        &TranscriptMeta {
            model: Some("gemini-4-neon-xhigh".into()),
            effort: Some("xhigh".into()),
            permission: None,
            context_tokens: Some(320_000),
            context_window: None,
        }
    );
    assert_eq!(
        items(&t),
        [
            user("[shot.jpg]"),
            ChatItem::Thinking("分析截图".into()),
            reply("收到"),
        ]
    );

    // Pi
    let dir = TempDir::new("pi-meta");
    let path = dir.0.join("p.jsonl");
    std::fs::write(
        &path,
        [
            r#"{"type":"model_change","modelId":"claude-sonnet-4-5"}"#,
            r#"{"type":"thinking_level_change","thinkingLevel":"high"}"#,
            r#"{"type":"message","message":{"role":"assistant","usage":{"input":2000,"cacheRead":8000,"cacheWrite":500},"content":[{"type":"text","text":"ok"}]}}"#,
        ]
        .join("\n")
            + "\n",
    )
    .unwrap();
    let mut t = open(ChatAgent::Pi, "p", path);
    assert!(t.poll().unwrap());
    assert_eq!(t.meta().model.as_deref(), Some("claude-sonnet-4-5"));
    assert_eq!(t.meta().effort.as_deref(), Some("high"));
    assert_eq!(t.meta().context_tokens, Some(10_500));

    // OpenCode
    let dir = TempDir::new("oc-meta");
    let db = dir.0.join("opencode.db");
    let connection = rusqlite::Connection::open(&db).unwrap();
    connection
        .execute_batch(
            r#"CREATE TABLE message (id, session_id, time_created, data);
               CREATE TABLE part (id, message_id, session_id, data);
               INSERT INTO message VALUES ('m1', 's', 1, '{"role":"assistant","modelID":"claude-opus-4-6","tokens":{"input":1000,"cache":{"read":50000,"write":0}}}');
               INSERT INTO part VALUES ('p1', 'm1', 's', '{"type":"reasoning","text":"推理"}'), ('p2', 'm1', 's', '{"type":"text","text":"答"}');"#,
        )
        .unwrap();
    let mut t = open(ChatAgent::OpenCode, "s", db);
    assert!(t.poll().unwrap());
    assert_eq!(t.meta().model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(t.meta().context_tokens, Some(51_000));
    assert_eq!(items(&t), [ChatItem::Thinking("推理".into()), reply("答")]);
}

#[test]
fn codex_plan_follows_appended_tool_calls_and_clears() {
    use crate::transcript::TaskStatus;
    use std::io::Write;
    let dir = TempDir::new("codex-plan");
    let path = dir.0.join("a.jsonl");
    let mut file = std::fs::File::create(&path).unwrap();
    let mut t = open(ChatAgent::Codex, "c", path);
    let calls = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"update_plan","call_id":"a","arguments":"{\"plan\":[{\"step\":\"compile\",\"status\":\"in_progress\"}]}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"update_plan","call_id":"b","arguments":{"plan":[{"step":"compile","status":"completed"},{"step":"test","status":"in_progress"}]}}}"#,
        r#"{"type":"event_msg","payload":{"type":"plan_updated","plan":[]}}"#,
    ];
    writeln!(file, "{}", calls[0]).unwrap();
    t.poll().unwrap();
    assert_eq!(t.tasks().len(), 1);
    assert_eq!(t.tasks()[0].status, TaskStatus::Active);
    writeln!(file, "{}", calls[1]).unwrap();
    t.poll().unwrap();
    assert_eq!(t.tasks().len(), 2);
    assert_eq!(t.tasks()[0].status, TaskStatus::Done);
    assert_eq!(t.tasks()[1].title, "test");
    writeln!(file, "{}", calls[2]).unwrap();
    t.poll().unwrap();
    assert!(t.tasks().is_empty());
}

#[test]
fn antigravity_background_tasks_and_update_steps_lifecycle() {
    use crate::transcript::{BackgroundTaskState, TaskStatus};
    let dir = TempDir::new("agy-bg");
    let path = dir.0.join("transcript.jsonl");
    let lines = [
        r#"{"step_index":0,"type":"USER_INPUT","content":"<USER_REQUEST>\n跑全量测试\n</USER_REQUEST>"}"#,
        r#"{"step_index":1,"type":"PLANNER_RESPONSE","content":"","tool_calls":[{"name":"update_steps","args":{"steps":"[{\"status\":\"in_progress\",\"title\":\"Run tests\"},{\"status\":\"pending\",\"title\":\"Verify\"}]"}},{"name":"run_command","args":{"CommandLine":"\"cargo test\"","toolSummary":"\"Run cargo test\""}},{"name":"run_command","args":{"CommandLine":"\"cargo clippy\"","toolSummary":"\"Run clippy\""}}]}"#,
        r#"{"step_index":2,"type":"GENERIC","status":"DONE"}"#,
        r#"{"step_index":3,"type":"GENERIC","status":"RUNNING","content":"Created At: 2026-12-27T15:00:00+08:00\nTool is running as a background task with task id: conv/task-1\nTask Description: cargo test\n"}"#,
        r#"{"step_index":4,"type":"GENERIC","status":"RUNNING","content":"Created At: 2026-12-27T15:00:01+08:00\nTool is running as a background task with task id: conv/task-2\nTask Description: cargo clippy\n"}"#,
    ];
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    let mut t = open(ChatAgent::Antigravity, "agy-bg", path.clone());
    assert!(t.poll().unwrap());

    assert_eq!(t.tasks().len(), 2);
    assert_eq!(t.tasks()[0].status, TaskStatus::Active);
    assert_eq!(t.background_tasks().len(), 2);
    assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Running);
    assert_eq!(t.background_tasks()[0].title, "Run cargo test");
    assert_eq!(t.background_tasks()[1].state, BackgroundTaskState::Running);
    assert!(matches!(
        t.items()[2].as_ref(),
        ChatItem::Tool { state: ToolState::Running, .. }
    ));

    // task-1 退出码 101 失败；task-2 被取消。
    let done_lines = [
        r#"{"step_index":5,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] sender=conv/task-1 content=Task id \"conv/task-1\" finished with result:\nDuration: 42s\nCommand exited with code 101.\n\nCommand output:\nboom\nLog: file:///tmp/t1.log\n</SYSTEM_MESSAGE>"}"#,
        r#"{"step_index":6,"type":"SYSTEM_MESSAGE","content":"<SYSTEM_MESSAGE>\n[Message] sender=conv/task-2 content=Task id \"conv/task-2\" was canceled with result:\nTool execution was canceled\nLog: file:///tmp/t2.log\n</SYSTEM_MESSAGE>"}"#,
    ];
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    for line in done_lines {
        use std::io::Write;
        writeln!(file, "{line}").unwrap();
    }
    assert!(t.poll().unwrap());
    assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Failed);
    assert_eq!(t.background_tasks()[0].exit_code, Some(101));
    assert_eq!(t.background_tasks()[0].duration.as_deref(), Some("42s"));
    assert_eq!(t.background_tasks()[1].state, BackgroundTaskState::Canceled);
    let tool_idx = t.background_tasks()[0].item_index.unwrap();
    assert_eq!(
        t.item_metas()[tool_idx].tool.as_ref().unwrap().output,
        "boom"
    );
    assert_eq!(
        t.item_metas()[tool_idx].tool.as_ref().unwrap().exit_code,
        Some(101)
    );
    assert!(matches!(
        t.items()[tool_idx].as_ref(),
        ChatItem::Tool { state: ToolState::Failed, .. }
    ));
}

#[test]
fn codex_background_pty_lifecycle() {
    use crate::transcript::BackgroundTaskState;
    use std::io::Write;
    let dir = TempDir::new("codex-bg-pty");
    let path = dir.0.join("rollout.jsonl");
    let initial = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c1","arguments":"{\"cmd\":\"python3 -m http.server 8765\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"Chunk ID: 154c3e\nWall time: 1.0025 seconds\nProcess running with session ID 28005\nOriginal token count: 17\nOutput:\nServing HTTP on 127.0.0.1 port 8765\n"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"c2","arguments":"{\"cmd\":\"git rebase --continue\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c2","output":"Chunk ID: b1ed4d\nWall time: 1.0021 seconds\nProcess running with session ID 51900\nOriginal token count: 0\nOutput:\n"}}"#,
    ];
    std::fs::write(&path, format!("{}\n", initial.join("\n"))).unwrap();
    let mut t = open(ChatAgent::Codex, "codex-bg-pty", path.clone());
    assert!(t.poll().unwrap());

    assert_eq!(t.background_tasks().len(), 2);
    assert_eq!(t.background_tasks()[0].id, "codex-session:28005");
    assert_eq!(t.background_tasks()[0].kind, "Bash");
    assert_eq!(t.background_tasks()[0].title, "python3 -m http.server 8765");
    assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Running);
    assert_eq!(t.background_tasks()[1].id, "codex-session:51900");
    assert_eq!(t.background_tasks()[1].state, BackgroundTaskState::Running);
    assert!(matches!(
        t.items()[0].as_ref(),
        ChatItem::Tool { state: ToolState::Running, .. }
    ));

    // write_stdin 仍在运行，以及 stdin is closed 错误，都不应结束后台进程。
    let progress = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"write_stdin","call_id":"w1","arguments":"{\"session_id\":28005,\"chars\":\"\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"w1","output":"Chunk ID: a03bf2\nWall time: 5.0032 seconds\nProcess running with session ID 28005\nOriginal token count: 0\nOutput:\nGET / 200\n"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"write_stdin","call_id":"w2","arguments":"{\"session_id\":28005,\"chars\":\"\\u0003\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"w2","output":"write_stdin failed: stdin is closed for this session; rerun exec_command with tty=true to keep stdin open"}}"#,
    ];
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    for line in progress {
        writeln!(file, "{line}").unwrap();
    }
    assert!(t.poll().unwrap());
    assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Running);
    assert_eq!(t.background_tasks()[0].duration.as_deref(), Some("5s"));
    assert_eq!(t.background_tasks()[0].detail, "GET / 200");

    // 28005 退出码 0 结束；51900 退出码 2 失败。
    let finish = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"write_stdin","call_id":"w3","arguments":"{\"session_id\":28005,\"chars\":\"\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"w3","output":"Chunk ID: done1\nWall time: 12.4 seconds\nProcess exited with code 0\nOriginal token count: 5\nOutput:\nstopped cleanly\n"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"write_stdin","call_id":"w4","arguments":"{\"session_id\":51900,\"chars\":\"\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"w4","output":"Chunk ID: fail1\nWall time: 4.5443 seconds\nProcess exited with code 2\nOriginal token count: 5\nOutput:\nconflict\n"}}"#,
    ];
    for line in finish {
        writeln!(file, "{line}").unwrap();
    }
    assert!(t.poll().unwrap());
    assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Done);
    assert_eq!(t.background_tasks()[0].exit_code, Some(0));
    assert_eq!(t.background_tasks()[0].duration.as_deref(), Some("12s"));
    let idx0 = t.background_tasks()[0].item_index.unwrap();
    assert!(matches!(
        t.items()[idx0].as_ref(),
        ChatItem::Tool { state: ToolState::Done, .. }
    ));
    assert_eq!(
        t.item_metas()[idx0].tool.as_ref().unwrap().output,
        "stopped cleanly"
    );

    assert_eq!(t.background_tasks()[1].state, BackgroundTaskState::Failed);
    assert_eq!(t.background_tasks()[1].exit_code, Some(2));
    assert_eq!(t.background_tasks()[1].duration.as_deref(), Some("5s"));
    let idx1 = t.background_tasks()[1].item_index.unwrap();
    assert!(matches!(
        t.items()[idx1].as_ref(),
        ChatItem::Tool { state: ToolState::Failed, .. }
    ));
    assert_eq!(
        t.item_metas()[idx1].tool.as_ref().unwrap().output,
        "conflict"
    );
}

#[test]
fn codex_background_script_cell_lifecycle() {
    use crate::transcript::BackgroundTaskState;
    use std::io::Write;
    let dir = TempDir::new("codex-bg-cell");
    let path = dir.0.join("rollout.jsonl");
    let lines = [
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"e1","input":"await tools.exec_command({cmd: \"sleep 5\"})"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"e1","output":"Script running with cell ID g10:7\nWall time 1.0 seconds\nOutput:\n"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"wait","call_id":"wt1","arguments":"{\"cell_id\":\"g10:7\",\"yield_time_ms\":1000}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"wt1","output":"Script running with cell ID g10:7\nWall time 2.5 seconds\nOutput:\nhalfway"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"e2","input":"await tools.exec_command({cmd: \"bad\"})"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"e2","output":"Script running with cell ID g31:22\nWall time 1.0 seconds\nOutput:\n"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"e3","input":"await tools.exec_command({cmd: \"cancel\"})"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"e3","output":"Script running with cell ID g5:323\nWall time 1.0 seconds\nOutput:\n"}}"#,
    ];
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    let mut t = open(ChatAgent::Codex, "codex-bg-cell", path.clone());
    assert!(t.poll().unwrap());

    // wait 调用不生成工具项。
    assert_eq!(t.items().len(), 3);
    assert_eq!(t.background_tasks().len(), 3);
    assert_eq!(t.background_tasks()[0].id, "codex-cell:g10:7");
    assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Running);
    assert_eq!(t.background_tasks()[0].detail, "halfway");

    let finish = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"wait","call_id":"wt2","arguments":"{\"cell_id\":\"g10:7\",\"yield_time_ms\":1000}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"wt2","output":[{"type":"input_text","text":"Script completed\nWall time 0.2 seconds\nOutput:\n"},{"type":"input_text","text":"{\"chunk_id\":\"e26997\",\"wall_time_seconds\":5.3218,\"exit_code\":0,\"output\":\"ok\"}"}]}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"wait","call_id":"wt3","arguments":"{\"cell_id\":\"g31:22\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"wt3","output":"Script failed\nWall time 3.1 seconds\nOutput:\nboom"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"wait","call_id":"wt4","arguments":"{\"cell_id\":\"g5:323\",\"terminate\":true}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"wt4","output":"Script terminated\nWall time 0.0 seconds\nOutput:\n"}}"#,
    ];
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    for line in finish {
        writeln!(file, "{line}").unwrap();
    }
    assert!(t.poll().unwrap());
    assert_eq!(t.items().len(), 3);

    assert_eq!(t.background_tasks()[0].state, BackgroundTaskState::Done);
    assert_eq!(t.background_tasks()[0].exit_code, Some(0));
    assert_eq!(t.background_tasks()[0].duration.as_deref(), Some("5s"));
    assert_eq!(
        t.item_metas()[0].tool.as_ref().unwrap().output,
        "ok"
    );

    assert_eq!(t.background_tasks()[1].state, BackgroundTaskState::Failed);
    assert_eq!(t.background_tasks()[1].duration.as_deref(), Some("3s"));
    assert!(matches!(
        t.items()[1].as_ref(),
        ChatItem::Tool { state: ToolState::Failed, .. }
    ));

    assert_eq!(t.background_tasks()[2].state, BackgroundTaskState::Canceled);
}

#[test]
fn codex_background_subagents_lifecycle() {
    use crate::transcript::BackgroundTaskState;
    let lines = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"spawn_agent","call_id":"s1","arguments":"{\"message\":\"Review docs\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"s1","output":"{\"agent_id\":\"a1\",\"nickname\":\"Hume\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"spawn_agent","call_id":"s2","arguments":"{\"task_name\":\"backflow\",\"message\":\"Refactor backflow\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"s2","output":"{\"task_name\":\"/root/backflow\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"spawn_agent","call_id":"s3","arguments":"{\"message\":\"Check lint\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"s3","output":"{\"agent_id\":\"a3\",\"nickname\":\"Kant\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"spawn_agent","call_id":"s4","arguments":"{\"message\":\"Long scan\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"s4","output":"{\"agent_id\":\"a4\",\"nickname\":\"Locke\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"ex1","input":"await tools.multi_agent_v1__spawn_agent({message: \"Research\"})"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"ex1","output":"Script completed\nWall time 2.6 seconds\nOutput:\n\n[\"Codex CLI\",{\"agent_id\":\"a2\",\"nickname\":\"Pascal\"}]"}}"#,
        // a1 通过 <subagent_notification> 完成（不能产生 User 消息）。
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<subagent_notification>\n{\"agent_path\":\"a1\",\"status\":{\"completed\":\"all good\"}}\n</subagent_notification>"}]}}"#,
        // /root/backflow 通过 agent_message FINAL_ANSWER 完成。
        r#"{"type":"response_item","payload":{"type":"agent_message","author":"/root/backflow","recipient":"/root","content":[{"type":"input_text","text":"Message Type: FINAL_ANSWER\nTask name: /root\nSender: /root/backflow\nPayload:\ndone backflow"}]}}"#,
        // a3 通过 wait_agent 完成；a4 通过 close_agent 取消。
        r#"{"type":"response_item","payload":{"type":"function_call","name":"wait_agent","call_id":"wa1","arguments":"{\"targets\":[\"a3\"]}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"wa1","output":"{\"status\":{\"a3\":{\"errored\":\"boom\"}},\"timed_out\":false}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"close_agent","call_id":"cl1","arguments":"{\"target\":\"a4\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"cl1","output":"{\"closed\":true}"}}"#,
        // a2 完成后不应影响已经 Done 的 exec 工具项。
        r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<subagent_notification>\n{\"agent_path\":\"a2\",\"status\":{\"failed\":\"oops\"}}\n</subagent_notification>"}]}}"#,
    ];
    let dir = TempDir::new("codex-bg-agents");
    let path = dir.0.join("rollout.jsonl");
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    let mut t = open(ChatAgent::Codex, "codex-bg-agents", path);
    assert!(t.poll().unwrap());

    assert!(
        !t.items()
            .iter()
            .any(|i| matches!(i.as_ref(), ChatItem::User(_)))
    );

    let find = |id: &str| {
        t.background_tasks()
            .iter()
            .find(|task| task.id == id)
            .unwrap()
    };
    let a1 = find("codex-agent:a1");
    assert_eq!(a1.kind, "Agent");
    assert_eq!(a1.title, "Hume: Review docs");
    assert_eq!(a1.state, BackgroundTaskState::Done);
    assert_eq!(
        t.item_metas()[a1.item_index.unwrap()]
            .tool
            .as_ref()
            .unwrap()
            .output,
        "all good"
    );

    let bf = find("codex-agent:/root/backflow");
    assert_eq!(bf.state, BackgroundTaskState::Done);
    assert_eq!(bf.title, "backflow: Refactor backflow");

    let a3 = find("codex-agent:a3");
    assert_eq!(a3.state, BackgroundTaskState::Failed);

    let a4 = find("codex-agent:a4");
    assert_eq!(a4.state, BackgroundTaskState::Canceled);

    let a2 = find("codex-agent:a2");
    assert_eq!(a2.title, "Pascal: Codex CLI");
    assert_eq!(a2.state, BackgroundTaskState::Failed);
    let exec_idx = a2.item_index.unwrap();
    assert!(matches!(
        t.items()[exec_idx].as_ref(),
        ChatItem::Tool { state: ToolState::Done, .. }
    ));
}

#[test]
fn codex_turn_aborted_preserves_subagents_and_cancels_cells() {
    use crate::transcript::BackgroundTaskState;
    use std::io::Write;
    let dir = TempDir::new("codex-abort-bg");
    let path = dir.0.join("rollout.jsonl");
    let lines = [
        r#"{"type":"response_item","payload":{"type":"function_call","name":"spawn_agent","call_id":"s1","arguments":"{\"message\":\"Independent task\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"s1","output":"{\"agent_id\":\"sub-1\",\"nickname\":\"Descartes\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call","name":"exec","call_id":"e1","input":"await tools.exec_command({cmd: \"long\"})"}}"#,
        r#"{"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"e1","output":"Script running with cell ID g9:1\nWall time 1.0 seconds\nOutput:\n"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","call_id":"p1","arguments":"{\"cmd\":\"tail -f x\"}"}}"#,
        r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"p1","output":"Chunk ID: c\nWall time: 1.0 seconds\nProcess running with session ID 999\nOutput:\n"}}"#,
        r#"{"type":"event_msg","payload":{"type":"turn_aborted"}}"#,
    ];
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();
    let mut t = open(ChatAgent::Codex, "codex-abort-bg", path.clone());
    assert!(t.poll().unwrap());

    fn find<'a>(tr: &'a Transcript, id: &str) -> &'a crate::transcript::BackgroundTask {
        tr.background_tasks()
            .iter()
            .find(|task| task.id == id)
            .unwrap()
    }
    assert_eq!(
        find(&t, "codex-agent:sub-1").state,
        BackgroundTaskState::Running
    );
    assert_eq!(
        find(&t, "codex-cell:g9:1").state,
        BackgroundTaskState::Canceled
    );
    assert_eq!(
        find(&t, "codex-session:999").state,
        BackgroundTaskState::Canceled
    );

    // turn_aborted 之后子 agent 仍可回传完成通知。
    let mut file = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
    writeln!(
        file,
        r#"{{"type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"<subagent_notification>\n{{\"agent_path\":\"sub-1\",\"status\":{{\"completed\":\"finished late\"}}}}\n</subagent_notification>"}}]}}}}"#
    )
    .unwrap();
    assert!(t.poll().unwrap());
    assert_eq!(
        find(&t, "codex-agent:sub-1").state,
        BackgroundTaskState::Done
    );
    let idx = find(&t, "codex-agent:sub-1").item_index.unwrap();
    assert!(matches!(
        t.items()[idx].as_ref(),
        ChatItem::Tool { state: ToolState::Done, .. }
    ));
}
