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
