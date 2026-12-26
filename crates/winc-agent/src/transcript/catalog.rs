//! 从本地 Codex 配置解析模型目录。目录可能包含几 MB 的提示词，只保留选择器需要的字段。
use super::process::Procs;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use toml_edit::Document;
use winc_config::Json;

/// 模型选择器使用的目录条目。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// 传给 Codex 的模型标识。
    pub id: String,
    /// 目录中的显示名。
    pub label: String,
    /// 模型用途说明。
    pub description: String,
    /// 支持的思考强度。
    pub efforts: Vec<String>,
    /// 默认思考强度。
    pub default_effort: Option<String>,
}

/// 当前会话可能在自定义 `CODEX_HOME` 里；刚启动时还没有会话文件。
pub fn codex_models(session: Option<&Path>, pid: Option<u32>, cwd: Option<&Path>) -> Vec<Model> {
    let Some(home) = std::env::home_dir() else {
        return vec![];
    };
    let root = session
        .and_then(|file| file.ancestors().find(|dir| dir.ends_with("sessions")))
        .and_then(Path::parent)
        .map(Path::to_owned)
        .or_else(|| {
            pid.and_then(|pid| Procs::now().env(pid, "CODEX_HOME"))
                .map(PathBuf::from)
        })
        .or_else(|| std::env::var_os("CODEX_HOME").map(PathBuf::from))
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| home.join(".codex"));
    load(&home, &expand(&root, &home), cwd)
}

fn expand(path: &Path, home: &Path) -> PathBuf {
    path.strip_prefix("~")
        .map_or_else(|_| path.to_owned(), |rest| home.join(rest))
}

fn read(path: &Path) -> Option<String> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > 32 * 1024 * 1024 {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

fn load(home: &Path, root: &Path, cwd: Option<&Path>) -> Vec<Model> {
    let configs: Vec<_> = std::iter::once(root.to_owned())
        .chain(cwd.map(|dir| dir.join(".codex")))
        .filter_map(|dir| {
            let doc = Document::parse(read(&dir.join("config.toml"))?).ok()?;
            Some((dir, doc))
        })
        .collect();
    let profile = configs
        .iter()
        .rev()
        .find_map(|(_, doc)| doc.get("profile")?.as_str());
    let path = |profile: Option<&str>| {
        configs.iter().rev().find_map(|(dir, doc)| {
            let table = match profile {
                Some(name) => doc.get("profiles")?.get(name)?,
                None => doc.as_item(),
            };
            let file = table.get("model_catalog_json")?.as_str()?.trim();
            (!file.is_empty()).then(|| dir.join(expand(Path::new(file), home)))
        })
    };
    profile
        .and_then(|name| path(Some(name)))
        .or_else(|| path(None))
        .into_iter()
        .chain([root.join("models_cache.json")])
        .find_map(|file| parse(&read(&file)?))
        .unwrap_or_default()
}

fn parse(text: &str) -> Option<Vec<Model>> {
    let data = Json::parse(text)?;
    let mut seen = HashSet::new();
    Some(
        data.get("models")?
            .as_array()?
            .iter()
            .filter_map(|item| {
                if item
                    .get("visibility")
                    .is_some_and(|v| v.as_str() != Some("list"))
                {
                    return None;
                }
                let id = item.get("slug")?.as_str()?.trim();
                // 选择后原样传给 /model，不能让目录条目附带参数或额外按键。
                if id.is_empty()
                    || id.starts_with('-')
                    || id.chars().any(|c| c.is_control() || c.is_whitespace())
                    || !seen.insert(id)
                {
                    return None;
                }
                let value = |key| {
                    item.get(key)?
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                };
                let efforts = item
                    .get("supported_reasoning_levels")
                    .and_then(Json::as_array)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|level| level.get("effort")?.as_str())
                    .filter(|s| {
                        !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                    .map(str::to_owned)
                    .collect();
                Some(Model {
                    id: id.to_owned(),
                    label: value("display_name").unwrap_or(id).to_owned(),
                    description: value("description").unwrap_or_default().to_owned(),
                    efforts,
                    default_effort: value("default_reasoning_level").map(str::to_owned),
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_models_keep_catalog_order_and_efforts() {
        let list = parse(r#"{"models":[{"slug":"hidden","visibility":"hide"},{"slug":"z","display_name":"Zed","description":"Fast","supported_reasoning_levels":[{"effort":"high"}],"default_reasoning_level":"high"},{"slug":"a","visibility":"list"},{"slug":"z"},{"slug":"bad\ncmd"},{"slug":"a --speed=fast"}]}"#).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].label, "Zed");
        assert_eq!(list[0].efforts, ["high"]);
        assert_eq!(list[1].label, "a");
    }

    #[test]
    fn profile_project_relative_and_cache_fallback() {
        let base = std::env::temp_dir().join(format!("winc-models-{}", std::process::id()));
        let root = base.join(".codex");
        let project = base.join("work");
        let local = project.join(".codex");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&local).unwrap();
        let catalog = |slug: &str| format!(r#"{{"models":[{{"slug":"{slug}"}}]}}"#);
        std::fs::write(root.join("models_cache.json"), catalog("fallback")).unwrap();
        std::fs::write(
            root.join("config.toml"),
            "profile = 'dev'\nmodel_catalog_json = '~/global.json'",
        )
        .unwrap();
        std::fs::write(base.join("global.json"), catalog("global")).unwrap();
        std::fs::write(
            local.join("config.toml"),
            "[profiles.dev]\nmodel_catalog_json = 'models.json'",
        )
        .unwrap();
        std::fs::write(local.join("models.json"), catalog("local")).unwrap();
        assert_eq!(load(&base, &root, None)[0].id, "global");
        assert_eq!(load(&base, &root, Some(&project))[0].id, "local");
        std::fs::write(local.join("models.json"), "broken").unwrap();
        assert_eq!(load(&base, &root, Some(&project))[0].id, "fallback");
        std::fs::remove_dir_all(base).unwrap();
    }
}
