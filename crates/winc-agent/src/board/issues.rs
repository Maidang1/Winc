//! GitHub Issues sync helpers using the user's logged-in `gh` CLI.

use std::path::Path;
use std::process::Command;

use winc_config::Json;

/// A GitHub issue fetched via `gh issue list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteIssue {
    /// Issue number.
    pub number: u64,
    /// Issue title.
    pub title: String,
    /// Issue body text.
    pub body: String,
    /// Web URL.
    pub url: String,
    /// True when the issue state is `CLOSED`.
    pub closed: bool,
}

/// Detects an `owner/repo` GitHub slug from `origin` (or `upstream`) in `cwd`.
#[must_use]
pub fn detect_github_remote(cwd: &Path) -> Option<String> {
    for remote in ["origin", "upstream"] {
        let output = Command::new("git")
            .args(["-C", &cwd.to_string_lossy(), "remote", "get-url", remote])
            .output()
            .ok()?;
        if !output.status.success() {
            continue;
        }
        let url = String::from_utf8_lossy(&output.stdout);
        if let Some(slug) = parse_github_remote_url(url.trim()) {
            return Some(slug);
        }
    }
    None
}

/// Parses `owner/repo` from HTTPS or SSH GitHub remote URLs.
#[must_use]
pub fn parse_github_remote_url(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .or_else(|| url.strip_prefix("git@github.com:"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    let trimmed = rest.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = trimmed.split('/');
    let owner = parts.next()?.trim();
    let repo = parts.next()?.trim();
    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    Some(format!("{owner}/{repo}"))
}

/// Fetches up to 100 issues from GitHub via `gh`.
///
/// # Errors
///
/// Returns a user-facing error message if `gh` fails or returns unexpected JSON.
pub fn fetch_github_issues(
    gh: &Path,
    cwd: &Path,
    repo: &str,
    label: Option<&str>,
) -> Result<Vec<RemoteIssue>, String> {
    let mut cmd = Command::new(gh);
    cmd.current_dir(cwd).args([
        "issue",
        "list",
        "--repo",
        repo,
        "--state",
        "all",
        "--limit",
        "100",
        "--json",
        "number,title,body,url,state",
    ]);
    if let Some(lbl) = label.map(str::trim).filter(|s| !s.is_empty()) {
        cmd.args(["--label", lbl]);
    }
    let output = cmd
        .output()
        .map_err(|e| format!("failed to run gh: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            "gh issue list failed (check `gh auth login`)".into()
        } else {
            msg.to_owned()
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed = Json::parse(&stdout).ok_or_else(|| "invalid JSON from gh issue list".to_owned())?;
    let arr = parsed
        .as_array()
        .ok_or_else(|| "expected JSON array from gh issue list".to_owned())?;
    let mut issues = Vec::new();
    for item in arr {
        let Some(number) = item.get("number").and_then(Json::as_number).map(|n| n as u64) else {
            continue;
        };
        let title = item
            .get("title")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        let body = item
            .get("body")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        let url = item
            .get("url")
            .and_then(Json::as_str)
            .unwrap_or_default()
            .to_owned();
        let closed = item
            .get("state")
            .and_then(Json::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("CLOSED"));
        issues.push(RemoteIssue {
            number,
            title,
            body,
            url,
            closed,
        });
    }
    Ok(issues)
}

/// Closes a GitHub issue with a closing comment via `gh`.
///
/// # Errors
///
/// Returns an error message when `gh issue close` fails.
pub fn close_github_issue(
    gh: &Path,
    cwd: &Path,
    repo: &str,
    number: u64,
    comment: &str,
) -> Result<(), String> {
    let output = Command::new(gh)
        .current_dir(cwd)
        .args([
            "issue",
            "close",
            &number.to_string(),
            "--repo",
            repo,
            "--comment",
            comment,
        ])
        .output()
        .map_err(|e| format!("failed to run gh: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(if msg.is_empty() {
            "gh issue close failed".into()
        } else {
            msg.to_owned()
        });
    }
    Ok(())
}
