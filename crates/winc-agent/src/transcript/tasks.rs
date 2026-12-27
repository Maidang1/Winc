//! 会话里的任务清单。整份计划替换上一版，Claude 的增量操作按工具调用编号关联结果。

use super::Json;
use std::collections::HashMap;

/// Agent 在本轮计划中报告的步骤状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TaskStatus {
    /// 尚未开始。
    #[default]
    Pending,
    /// 当前正在做。
    Active,
    /// 已完成。
    Done,
}

/// 后台任务的运行状态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BackgroundTaskState {
    /// 正在后台运行。
    #[default]
    Running,
    /// 已正常结束。
    Done,
    /// 运行失败或退出码非零。
    Failed,
    /// 已被取消。
    Canceled,
}

/// 在对话中发起并持续跟踪的后台任务。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BackgroundTask {
    /// 任务唯一编号（例如 `conv-id/task-296` 或 Claude 的 `tool_use_id` / `backgroundTaskId`）。
    pub id: String,
    /// 工具种类（例如 `Bash`、`Agent`）。
    pub kind: String,
    /// 简短标题。
    pub title: String,
    /// 命令描述或补充说明。
    pub detail: String,
    /// 当前状态。
    pub state: BackgroundTaskState,
    /// 运行耗时（若消息中提供，例如 `59s`、`1m 35s`）。
    pub duration: Option<String>,
    /// 退出码（若已结束且已知）。
    pub exit_code: Option<i64>,
    /// 对应 `Transcript::items` 中的工具调用下标。
    pub item_index: Option<usize>,
}

/// 从会话文件读取的任务，顺序与 agent 给出的清单一致。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Task {
    /// 增量更新使用的原始编号。
    pub id: String,
    /// 任务说明。
    pub title: String,
    /// 最新状态。
    pub status: TaskStatus,
}

#[derive(Debug, Default)]
pub(super) struct Tasks {
    pub(super) rows: Vec<Task>,
    pending: HashMap<String, Json>,
}

fn value<'a>(data: &'a Json, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        data.get(key)?
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    })
}

fn status(data: &Json) -> Option<TaskStatus> {
    match value(data, &["status", "state"])? {
        "completed" | "done" | "complete" | "skipped" => Some(TaskStatus::Done),
        "in_progress" | "inProgress" | "running" | "active" => Some(TaskStatus::Active),
        "pending" | "todo" | "not_started" | "failed" => Some(TaskStatus::Pending),
        _ => None,
    }
}

impl Tasks {
    pub(super) fn tool(&mut self, name: &str, id: &str, data: &Json) {
        match name.rsplit('.').next().unwrap_or(name) {
            "TodoWrite" | "todowrite" | "todo_write" | "todo" | "update_plan" | "update_steps" => {
                let parsed_owned;
                let rows = match data
                    .get("plan")
                    .or_else(|| data.get("todos"))
                    .or_else(|| data.get("items"))
                    .or_else(|| data.get("steps"))
                {
                    Some(Json::Array(arr)) => arr.as_slice(),
                    Some(Json::String(raw)) => {
                        parsed_owned = Json::parse(raw);
                        match parsed_owned.as_ref().and_then(Json::as_array) {
                            Some(arr) => arr,
                            None => return,
                        }
                    }
                    _ => return,
                };
                let tasks: Vec<_> = rows
                    .iter()
                    .filter_map(|row| {
                        let title = value(row, &["step", "content", "subject", "title", "text"])?;
                        Some(Task {
                            id: value(row, &["id", "taskId"]).unwrap_or_default().into(),
                            title: title.into(),
                            status: status(row).unwrap_or_default(),
                        })
                    })
                    .collect();
                if rows.is_empty() || !tasks.is_empty() {
                    self.rows = tasks;
                    self.pending.clear();
                }
            }
            "TaskCreate" | "TaskUpdate" if !id.is_empty() => {
                self.pending.insert(id.to_owned(), data.clone());
            }
            _ => {}
        }
    }

    pub(super) fn result(&mut self, result: &Json, entry: &Json) {
        let Some(id) = value(result, &["tool_use_id"]) else {
            return;
        };
        let Some(input) = self.pending.remove(id) else {
            return;
        };
        if result.get("is_error").and_then(Json::as_bool) == Some(true) {
            return;
        }
        let info = entry.get("toolUseResult").unwrap_or(&Json::Null);
        let task = info.get("task").unwrap_or(info);
        let parsed_id = value(result, &["content"])
            .and_then(|s| s.strip_prefix("Task #"))
            .and_then(|s| s.split_whitespace().next())
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
        let Some(id) = value(&input, &["taskId", "id"])
            .or_else(|| value(task, &["id", "taskId"]))
            .or(parsed_id)
        else {
            return;
        };
        if value(&input, &["status"]) == Some("deleted") {
            self.rows.retain(|row| row.id != id);
            return;
        }
        let title = value(&input, &["subject"]).or_else(|| value(task, &["subject"]));
        let state = status(&input).or_else(|| status(task));
        if let Some(row) = self.rows.iter_mut().find(|row| row.id == id) {
            if let Some(title) = title {
                row.title = title.into();
            }
            if let Some(state) = state {
                row.status = state;
            }
        } else if let Some(title) = title {
            self.rows.push(Task {
                id: id.into(),
                title: title.into(),
                status: state.unwrap_or_default(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn json(text: &str) -> Json {
        Json::parse(text).unwrap()
    }

    #[test]
    fn replaces_snapshots_and_ignores_malformed_plans() {
        let mut t = Tasks::default();
        t.tool("update_plan","1",&json(r#"{"plan":[{"step":"A","status":"completed"},{"step":"B","status":"in_progress"}]}"#));
        t.tool("update_plan", "2", &json(r#"{"plan":[{}]}"#));
        assert_eq!(t.rows.len(), 2);
        assert_eq!(t.rows[0].status, TaskStatus::Done);
        assert_eq!(t.rows[1].status, TaskStatus::Active);
        t.tool(
            "TodoWrite",
            "3",
            &json(r#"{"todos":[{"content":"new","status":"pending"}]}"#),
        );
        assert_eq!(t.rows[0].title, "new");
        t.tool("TodoWrite", "4", &json(r#"{"todos":[]}"#));
        assert!(t.rows.is_empty());
    }

    #[test]
    fn updates_claude_tasks_only_on_success() {
        let mut t = Tasks::default();
        t.tool("TaskCreate", "a", &json(r#"{"subject":"tests"}"#));
        t.result(
            &json(r#"{"tool_use_id":"a"}"#),
            &json(r#"{"toolUseResult":{"task":{"id":"7"}}}"#),
        );
        for (state, fail) in [("in_progress", false), ("completed", true)] {
            t.tool(
                "TaskUpdate",
                "b",
                &json(&format!(r#"{{"taskId":"7","status":"{state}"}}"#)),
            );
            t.result(
                &json(&format!(r#"{{"tool_use_id":"b","is_error":{fail}}}"#)),
                &Json::Null,
            );
        }
        assert_eq!(t.rows[0].status, TaskStatus::Active);
        t.tool(
            "TaskUpdate",
            "c",
            &json(r#"{"taskId":"7","status":"deleted"}"#),
        );
        t.result(&json(r#"{"tool_use_id":"c"}"#), &Json::Null);
        assert!(t.rows.is_empty());
    }

    #[test]
    fn parses_antigravity_update_steps_json_string() {
        let mut t = Tasks::default();
        t.tool(
            "update_steps",
            "",
            &json(r#"{"steps":"[{\"status\":\"done\",\"title\":\"Inspect\"},{\"status\":\"in_progress\",\"title\":\"Fix\"},{\"status\":\"skipped\",\"title\":\"Skip\"}]"}"#),
        );
        assert_eq!(t.rows.len(), 3);
        assert_eq!(t.rows[0].title, "Inspect");
        assert_eq!(t.rows[0].status, TaskStatus::Done);
        assert_eq!(t.rows[1].status, TaskStatus::Active);
        assert_eq!(t.rows[2].status, TaskStatus::Done);
    }
}
