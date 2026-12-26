//! 本机 Agent 的模型来源。只提取展示字段和单个命令参数，不保留配置中的凭据。
use super::{Model, read};
use crate::transcript::{ChatAgent, format_model_name, process::Procs};
use std::path::Path;
use winc_config::Json;

fn option(id: &str, label: Option<&str>, detail: Option<&str>) -> Option<Model> {
    if !valid_id(id) {
        return None;
    }
    Some(Model {
        id: id.to_owned(),
        label: label
            .filter(|s| !s.is_empty())
            .map_or_else(|| format_model_name(id), str::to_owned),
        description: detail.unwrap_or_default().to_owned(),
        efforts: vec![],
        default_effort: None,
    })
}

/// 是否可作为单个 CLI 参数传入。
#[must_use]
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn field<'a>(j: &'a Json, key: &str) -> Option<&'a str> {
    j.get(key)?.as_str()
}

/// Claude 没有自定义目录时提供的模型别名。
#[must_use]
pub fn claude_aliases() -> Vec<Model> {
    [
        ("fable", "Fable"),
        ("opus", "Opus"),
        ("sonnet", "Sonnet"),
        ("haiku", "Haiku"),
    ]
    .into_iter()
    .filter_map(|(id, label)| option(id, Some(label), None))
    .collect()
}

fn claude(data: &Json) -> Vec<Model> {
    let mut models: Vec<_> = data
        .get("modelPicker")
        .and_then(|p| p.get("options"))
        .and_then(Json::as_array)
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            option(
                field(m, "model").or_else(|| m.as_str())?,
                field(m, "label"),
                field(m, "description"),
            )
        })
        .collect();
    if models.is_empty() {
        models = claude_aliases();
        for m in &mut models {
            let key = format!("ANTHROPIC_DEFAULT_{}_MODEL", m.id.to_ascii_uppercase());
            if let Some(alias) = data.get("env").and_then(|e| field(e, &key)) {
                m.description = alias.to_owned();
            }
        }
        if let Some(id) = field(data, "model")
            && !models.iter().any(|m| m.id == id)
        {
            models.extend(option(id, None, None));
        }
    }
    models
}

fn providers(data: &Json) -> Vec<Model> {
    let mut out = vec![];
    if let Some(map) = data.get("providers").and_then(Json::as_object) {
        for (provider, entry) in map {
            for model in entry
                .get("models")
                .and_then(Json::as_array)
                .unwrap_or_default()
            {
                if let Some(id) = field(model, "id").or_else(|| model.as_str()) {
                    out.extend(option(
                        &format!("{provider}/{id}"),
                        field(model, "name"),
                        None,
                    ));
                }
            }
        }
    }
    out
}

fn grok(data: &Json) -> Vec<Model> {
    let mut out = vec![];
    if let Some(map) = data.get("models").and_then(Json::as_object) {
        for (id, entry) in map {
            let Some(info) = entry.get("info") else {
                continue;
            };
            if info.get("hidden").and_then(Json::as_bool) == Some(true) {
                continue;
            }
            if let Some(mut model) = option(id, field(info, "name"), field(info, "description")) {
                model.efforts = info
                    .get("reasoning_efforts")
                    .and_then(Json::as_array)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(Json::as_str)
                    .filter(|s| valid_id(s))
                    .map(str::to_owned)
                    .collect();
                out.push(model);
            }
        }
    }
    out
}

fn agy_list(text: &str) -> Vec<Model> {
    let mut out: Vec<Model> = vec![];
    let levels = ["low", "medium", "high", "xhigh", "max"];
    for (id, label) in text.lines().filter_map(|s| s.split_once('\t')) {
        let Some((base, level)) = id.rsplit_once('-').filter(|(_, l)| levels.contains(l)) else {
            out.extend(option(id, Some(label), None));
            continue;
        };
        let name = label.rsplit_once(" (").map_or(label, |(s, _)| s);
        if !out.iter().any(|m| m.id == base)
            && let Some(mut model) = option(base, Some(name), None)
        {
            model.default_effort = Some(level.to_owned());
            out.push(model);
        }
        if let Some(model) = out.iter_mut().find(|m| m.id == base) {
            if level == "high" {
                model.default_effort = Some(level.to_owned());
            }
            model.efforts.push(level.to_owned());
            model
                .efforts
                .sort_by_key(|l| levels.iter().position(|v| v == l));
            model.efforts.dedup();
        }
    }
    out
}

// 只在用户展开菜单时调用。超时回收子进程，列表不可用时仍可进终端。
fn agy(home: &Path) -> Option<Vec<Model>> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let bin = home.join(".local/bin/agy");
    let mut child = Command::new(if bin.is_file() { bin } else { "agy".into() })
        .current_dir(home)
        .arg("models")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(80)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    output
        .status
        .success()
        .then(|| agy_list(&String::from_utf8_lossy(&output.stdout)))
}

/// 在后台线程加载运行中会话可选的模型。
#[must_use]
pub fn models(
    agent: ChatAgent,
    session: Option<&Path>,
    pid: Option<u32>,
    cwd: Option<&Path>,
) -> Vec<Model> {
    let Some(home) = std::env::home_dir() else {
        return vec![];
    };
    let (env, folder, marker, file) = match agent {
        ChatAgent::Codex => return super::codex_models(session, pid, cwd),
        ChatAgent::OpenCode => return vec![],
        ChatAgent::Antigravity => return agy(&home).unwrap_or_default(),
        ChatAgent::Claude => ("CLAUDE_CONFIG_DIR", ".claude", "projects", "settings.json"),
        ChatAgent::Pi => (
            "PI_CODING_AGENT_DIR",
            ".pi/agent",
            "sessions",
            "models.json",
        ),
        ChatAgent::Omp => (
            "PI_CODING_AGENT_DIR",
            ".omp/agent",
            "sessions",
            "models.json",
        ),
        ChatAgent::Grok => ("GROK_HOME", ".grok", "sessions", "models_cache.json"),
    };
    let root = session
        .and_then(|p| p.ancestors().find(|a| a.ends_with(marker)))
        .and_then(Path::parent)
        .map(Path::to_owned)
        .or_else(|| pid.and_then(|id| Procs::now().env(id, env)).map(Into::into))
        .or_else(|| std::env::var_os(env).map(Into::into))
        .unwrap_or_else(|| home.join(folder));
    let data = read(&root.join(file))
        .and_then(|s| Json::parse(&s))
        .unwrap_or(Json::Null);
    let mut out = match agent {
        ChatAgent::Claude => claude(&data),
        ChatAgent::Grok => grok(&data),
        _ => providers(&data),
    };
    let mut seen = std::collections::HashSet::new();
    out.retain(|m| seen.insert(m.id.clone()));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn agent_catalogs_preserve_ids_and_filter_unsafe_options() {
        let opts=claude(&Json::parse(r#"{"modelPicker":{"options":[{"model":"vendor/model[1m]","label":"Custom"},{"model":"bad\n/clear"}]}}"#).unwrap());
        assert_eq!(opts.len(), 1);
        assert_eq!(opts[0].label, "Custom");
        let pi = providers(
            &Json::parse(r#"{"providers":{"local":{"models":[{"id":"api/m"}]}}}"#).unwrap(),
        );
        assert_eq!(pi[0].id, "local/api/m");
        let grok = grok(
            &Json::parse(r#"{"models":{"a":{"info":{"hidden":true}},"b":{"info":{"name":"B"}}}}"#)
                .unwrap(),
        );
        assert_eq!(grok.len(), 1);
        assert_eq!(grok[0].label, "B");
        let agy = agy_list("m-high\tM (High)\nm-low\tM (Low)\nother\tOther");
        assert_eq!(agy.len(), 2);
        assert_eq!(agy[0].efforts, ["low", "high"]);
        assert!(agy[1].efforts.is_empty());
    }
}
