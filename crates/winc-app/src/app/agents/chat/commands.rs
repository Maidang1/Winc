//! 补全只读 Markdown 元数据，无需执行自定义命令或载入其正文。
use super::ChatAgent;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

pub(super) type Commands = BTreeMap<String, String>;

fn scan(
    dir: &Path,
    prefix: &str,
    depth: usize,
    skills: bool,
    out: &mut Commands,
    budget: &mut usize,
) {
    if depth > 5 || *budget == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if *budget == 0 {
            break;
        }
        *budget -= 1;
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_symlink() {
            continue;
        }
        let path = e.path();
        let Some(name) = path.file_name().and_then(|x| x.to_str()) else {
            continue;
        };
        let stem = if kind.is_dir() {
            name
        } else if let Some(stem) = name.strip_suffix(".md") {
            stem
        } else {
            continue;
        };
        if stem.is_empty()
            || stem.starts_with('.')
            || !stem
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            continue;
        }
        let command = format!("{prefix}{stem}");
        if !skills && kind.is_dir() {
            scan(&path, &format!("{command}:"), depth + 1, false, out, budget);
            continue;
        }
        let path = if skills && kind.is_dir() {
            path.join("SKILL.md")
        } else if !skills && kind.is_file() {
            path
        } else {
            continue;
        };
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            continue;
        }
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        let mut text = Vec::new();
        if file.take(4096).read_to_end(&mut text).is_err() {
            continue;
        }
        let head = String::from_utf8_lossy(&text);
        let desc = if head.lines().next().is_some_and(|l| l.trim() == "---") {
            let fields: Vec<_> = head
                .lines()
                .skip(1)
                .take_while(|l| l.trim() != "---")
                .collect();
            if fields.iter().any(|l| {
                l.split_once(':')
                    .is_some_and(|(k, v)| k == "user-invocable" && v.trim() == "false")
            }) {
                continue;
            }
            fields
                .iter()
                .find_map(|l| l.strip_prefix("description:"))
                .unwrap_or("")
        } else {
            ""
        };
        out.insert(
            command,
            desc.trim()
                .trim_matches(['\'', '"'])
                .chars()
                .filter(|c| !c.is_control())
                .take(140)
                .collect(),
        );
    }
}

pub(super) fn discover(agent: ChatAgent, cwd: Option<&Path>, session: Option<&Path>) -> Commands {
    let mut out = Commands::new();
    let home = std::env::home_dir();
    let mut roots = Vec::new();
    let (config, dir) = match agent {
        ChatAgent::Claude => (".claude", "commands"),
        ChatAgent::Codex => (".codex", "prompts"),
        ChatAgent::Pi => (".pi/agent", "prompts"),
        ChatAgent::Omp => (".omp/agent", "prompts"),
        ChatAgent::OpenCode => (".opencode", "commands"),
        _ => return out,
    };
    if let Some(home) = home {
        roots.push(if agent == ChatAgent::OpenCode {
            home.join(".config/opencode")
        } else {
            home.join(config)
        });
    }
    if let Some(root) = session
        .and_then(|p| {
            p.ancestors().find(|d| match agent {
                ChatAgent::Claude => d.ends_with("projects"),
                ChatAgent::Codex => d.ends_with("sessions"),
                _ => false,
            })
        })
        .and_then(Path::parent)
        && !roots.iter().any(|p| p == root)
    {
        roots.push(root.into());
    }
    if let Some(cwd) = cwd {
        let mut parents = Vec::new();
        for p in cwd.ancestors().take(12) {
            parents.push(p);
            if p.join(".git").exists() {
                break;
            }
        }
        if !parents.last().is_some_and(|p| p.join(".git").exists()) {
            parents.truncate(1);
        }
        roots.extend(
            parents
                .iter()
                .rev()
                .map(|p| p.join(config.trim_end_matches("/agent"))),
        );
    }
    for root in roots {
        let prefix = if agent == ChatAgent::Codex {
            "prompts:"
        } else {
            ""
        };
        scan(&root.join(dir), prefix, 0, false, &mut out, &mut 512);
        if agent == ChatAgent::Claude {
            scan(&root.join("skills"), "", 0, true, &mut out, &mut 512);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_nested_commands_without_treating_paths_as_input() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("review");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("quick.md"),
            "---\ndescription: 快速检查\n---\nbody",
        )
        .unwrap();
        std::fs::write(dir.join("no.md"), "---\nuser-invocable: false\n---").unwrap();
        std::fs::write(dir.join("oops --flag.md"), "").unwrap();
        let mut out = Commands::new();
        scan(temp.path(), "", 0, false, &mut out, &mut 16);
        assert_eq!(
            out,
            Commands::from([("review:quick".into(), "快速检查".into())])
        );
    }
}
