//! OpenCode 2 的模型属于会话。所有调用都在后台线程进行，不给 TUI 输入伪命令。
use super::{Model, valid_id};
use std::{collections::HashSet, path::Path, process::Command};
use winc_config::Json;

/// 已从 OpenCode 服务读回的模型和强度。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// provider/model
    pub model: String,
    /// 空值表示模型默认强度。
    pub variant: Option<String>,
}

fn version_two(version: &str) -> bool {
    version
        .split_whitespace()
        .any(|s| s.trim_start_matches('v').starts_with("2."))
}

/// 仅操作已关联的本地共享服务会话。
pub fn shared_session(id: &str, args: &[String]) -> bool {
    id.strip_prefix("ses_").is_some_and(|v| {
        !v.is_empty() && v.len() <= 128 && v.bytes().all(|c| c.is_ascii_alphanumeric())
    }) && !args.iter().any(|a| {
        matches!(a.as_str(), "--fork" | "--standalone" | "--server")
            || a.starts_with("--fork=")
            || a.starts_with("--server=")
            || a.starts_with("--standalone=")
    })
}

fn run(dir: &Path, args: &[&str]) -> Option<String> {
    crate::remote_chat::run(
        Command::new("opencode").current_dir(dir).args(args),
        8,
        16 * 1024 * 1024,
    )
}

fn api(dir: &Path, args: &[&str]) -> Option<Json> {
    let mut result = Json::parse(&run(dir, args)?)?;
    if let Json::Object(fields) = &mut result {
        fields.remove("data")
    } else {
        None
    }
}

fn field<'a>(obj: &'a Json, key: &str) -> Option<&'a str> {
    obj.get(key)?.as_str().filter(|s| valid_id(s))
}

fn model_id(obj: &Json) -> Option<String> {
    let provider = field(obj, "providerID")?;
    if provider.contains('/') {
        return None;
    }
    Some(format!("{provider}/{}", field(obj, "id")?))
}

fn models(data: &Json) -> Vec<Model> {
    let mut seen = HashSet::new();
    data.as_array()
        .unwrap_or_default()
        .iter()
        .filter_map(|m| {
            let id = model_id(m)?;
            if m.get("enabled").and_then(Json::as_bool) == Some(false) || !seen.insert(id.clone()) {
                return None;
            }
            let mut efforts = Vec::new();
            for v in m
                .get("variants")
                .and_then(Json::as_array)
                .unwrap_or_default()
            {
                if let Some(level) = field(v, "id")
                    && level != "default"
                    && !efforts.iter().any(|s| s == level)
                {
                    efforts.push(level.to_owned());
                }
            }
            Some(Model {
                label: m
                    .get("name")
                    .and_then(Json::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(field(m, "id")?)
                    .to_owned(),
                description: field(m, "providerID")?.to_owned(),
                id,
                efforts,
                default_effort: None,
            })
        })
        .collect()
}

fn location(dir: &Path) -> Option<String> {
    let mut query = String::from("location%5Bdirectory%5D=");
    for b in dir.to_str()?.bytes() {
        use std::fmt::Write;
        write!(query, "%{b:02X}").ok()?;
    }
    Some(query)
}

fn current(dir: &Path, id: &str) -> Option<Selection> {
    if !shared_session(id, &[]) {
        return None;
    }
    let session = api(dir, &["api", "GET", &format!("/api/session/{id}")])?;
    if field(&session, "id")? != id {
        return None;
    }
    let default;
    let m = if let Some(m) = session.get("model").filter(|v| v.as_object().is_some()) {
        m
    } else {
        default = api(
            dir,
            &[
                "api",
                "GET",
                &format!("/api/model/default?{}", location(dir)?),
            ],
        )?;
        &default
    };
    Some(Selection {
        model: model_id(m)?,
        variant: field(m, "variant")
            .filter(|v| *v != "default")
            .map(str::to_owned),
    })
}

/// OpenCode 1、未绑定的会话和不可用的服务不显示可切换选项。
pub fn load(dir: &Path, id: &str) -> Option<(Vec<Model>, Selection)> {
    if !shared_session(id, &[]) || !version_two(&run(dir, &["--version"])?) {
        return None;
    }
    let url = format!("/api/model?{}", location(dir)?);
    for delay in [0, 100, 200, 400, 800, 1600] {
        if delay > 0 {
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
        let list = models(&api(dir, &["api", "GET", &url])?);
        if !list.is_empty() {
            return Some((list, current(dir, id)?));
        }
    }
    None
}

/// 重新确认原选择，避免覆盖从终端作出的更改。只有回读一致才算成功。
pub fn switch(dir: &Path, id: &str, expected: &Selection, next: &Selection) -> Option<Selection> {
    if !shared_session(id, &[]) || current(dir, id)? != *expected {
        return None;
    }
    let (provider, model) = next.model.split_once('/')?;
    let mut fields = vec![
        ("providerID", Json::String(provider.to_owned())),
        ("id", Json::String(model.to_owned())),
    ];
    if let Some(v) = &next.variant {
        fields.push(("variant", Json::String(v.clone())));
    }
    let body = Json::object([("model", Json::object(fields))]).write(0);
    let _response = run(
        dir,
        &[
            "api",
            "POST",
            &format!("/api/session/{id}/model"),
            "-d",
            &body,
        ],
    )?;
    current(dir, id).filter(|read| read == next)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_and_session_guards() {
        assert!(version_two("opencode v2.0.29"));
        assert!(!version_two("1.2.3"));
        assert!(!shared_session("ses_../x", &[]));
        for flag in ["--fork", "--server", "--server=x", "--standalone"] {
            assert!(!shared_session("ses_A1", &[flag.to_owned()]));
        }
    }
    #[test]
    fn catalog_keeps_only_enabled_models_and_distinct_variants() {
        let list=models(&Json::parse(r#"[{"providerID":"x","id":"a/b","variants":[{"id":"default"},{"id":"low"},{"id":"low"}]},{"providerID":"x","id":"a/b"},{"providerID":"x","id":"no","enabled":false}]"#).unwrap());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "x/a/b");
        assert_eq!(list[0].efforts, ["low"]);
    }

    #[test]
    #[ignore = "requires a disposable OpenCode 2 service and synthetic session"]
    fn isolated_opencode_roundtrip() {
        let dir = std::env::var_os("WINC_TEST_OC_DIR").unwrap();
        let dir = Path::new(&dir);
        let id = std::env::var("WINC_TEST_OC_SESSION").unwrap();
        let (list, old) = load(dir, &id).unwrap();
        let other = list
            .iter()
            .find(|m| m.id != old.model && !m.efforts.is_empty())
            .unwrap();
        let model = Selection {
            model: other.id.clone(),
            variant: None,
        };
        let effort = Selection {
            model: other.id.clone(),
            variant: Some(other.efforts[0].clone()),
        };
        assert_eq!(switch(dir, &id, &old, &model), Some(model.clone()));
        assert_eq!(switch(dir, &id, &model, &effort), Some(effort.clone()));
        assert_eq!(switch(dir, &id, &model, &old), None);
        assert_eq!(switch(dir, &id, &effort, &old), Some(old.clone()));
        eprintln!("verified {old:?} -> {model:?} -> {effort:?} -> original");
    }
}
