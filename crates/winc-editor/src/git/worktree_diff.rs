//! 单个 Git 工作树的改动统计与任意版本文件内容读取（供 Agent 看板使用）。

use std::path::{Path, PathBuf};

use super::parse::{bytes_to_path, parse_numstat};
use super::{Cancel, Change, Git, STATUS_TIMEOUT};

/// 单个工作树中一个已改动文件的摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeChangedFile {
    /// 文件绝对路径。
    pub path: PathBuf,
    /// 更改种类。
    pub change: Change,
    /// 新增行数。
    pub added: usize,
    /// 删除行数。
    pub deleted: usize,
}

/// 单个工作树的改动统计（`git diff --numstat HEAD` + 未跟踪文件，或独立工作树的合并基点比较）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorktreeDiffSummary {
    /// 规范化后的工作树根目录。
    pub root: PathBuf,
    /// 全部追踪文件的合计新增行数。
    pub added: usize,
    /// 全部追踪文件的合计删除行数。
    pub deleted: usize,
    /// 未跟踪文件数量。
    pub untracked: usize,
    /// 是否回退为与主分支合并基点比较（包含工作树已提交的改动）。
    pub includes_committed: bool,
    /// 对比基点引用或提交号（默认 `HEAD`）。
    pub base_ref: String,
    /// 已改动文件清单。
    pub files: Vec<WorktreeChangedFile>,
}

impl Git {
    /// 统计 `dir` 所在工作树的改动行数和文件列表；独立工作树无未提交改动时回退到与主分支
    /// 合并基点比较并置 `includes_committed = true`。
    ///
    /// # Errors
    ///
    /// `git` 执行失败或 `dir` 不是 Git 仓库时返回原因。
    pub fn worktree_diff_summary(
        &self,
        dir: &Path,
        cancel: &Cancel,
    ) -> Result<WorktreeDiffSummary, String> {
        let top = self
            .rev_parse_path(dir, "--show-toplevel", cancel)
            .unwrap_or_else(|| dir.to_path_buf());
        let top = winc_config::files::canonicalize(&top).unwrap_or(top);

        let mut numstat = self.diff_numstat(&top, &["diff", "--numstat", "-z", "HEAD"], cancel)?;
        let untracked_paths = self.untracked_files(&top, cancel)?;
        let untracked = untracked_paths.len();
        let mut includes_committed = false;
        let mut base_ref = "HEAD".to_owned();

        if numstat.is_empty() && untracked == 0 && self.is_linked_worktree(&top, cancel)
            && let Some(merge_base) = self.merge_base_with_main(&top, cancel)
            && let Some(head) = self.rev_parse_line(&top, "HEAD", cancel)
            && merge_base != head
        {
            let range = self.diff_numstat(
                &top,
                &["diff", "--numstat", "-z", &merge_base, "HEAD"],
                cancel,
            )?;
            if !range.is_empty() {
                numstat = range;
                includes_committed = true;
                base_ref = merge_base;
            }
        }

        let mut added = 0usize;
        let mut deleted = 0usize;
        let mut files: Vec<WorktreeChangedFile> = numstat
            .into_iter()
            .map(|(path, (a, d))| {
                added += a;
                deleted += d;
                WorktreeChangedFile {
                    path,
                    change: Change::Modified,
                    added: a,
                    deleted: d,
                }
            })
            .collect();
        for path in untracked_paths {
            files.push(WorktreeChangedFile {
                path,
                change: Change::Untracked,
                added: 0,
                deleted: 0,
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));

        Ok(WorktreeDiffSummary {
            root: top,
            added,
            deleted,
            untracked,
            includes_committed,
            base_ref,
            files,
        })
    }

    /// 读取仓库 `root` 中提交 `rev` 下的文件 `path` 内容；该版本中不存在时返回 `Ok(None)`。
    ///
    /// # Errors
    ///
    /// `path` 不在 `root` 下，或 `git` 出现非「文件不存在」的错误时返回原因。
    pub fn show_at(
        &self,
        root: &Path,
        rev: &str,
        path: &Path,
        cancel: &Cancel,
    ) -> Result<Option<Vec<u8>>, String> {
        let rel = path
            .strip_prefix(root)
            .map_err(|_| "文件不在该工作树内".to_owned())?;
        let rel_posix = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        let spec = format!("{rev}:{rel_posix}");
        let mut command = self.command(root);
        command.args(["--no-optional-locks", "show", &spec]);
        match self.run(&mut command, STATUS_TIMEOUT, cancel) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(_) => Ok(None),
        }
    }

    fn diff_numstat(
        &self,
        root: &Path,
        args: &[&str],
        cancel: &Cancel,
    ) -> Result<std::collections::HashMap<PathBuf, (usize, usize)>, String> {
        let mut command = self.command(root);
        command.arg("--no-optional-locks").args(args);
        let stdout = self.run(&mut command, STATUS_TIMEOUT, cancel)?;
        Ok(parse_numstat(&stdout, root))
    }

    fn untracked_files(&self, root: &Path, cancel: &Cancel) -> Result<Vec<PathBuf>, String> {
        let mut command = self.command(root);
        command.args([
            "--no-optional-locks",
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
        ]);
        let stdout = self.run(&mut command, STATUS_TIMEOUT, cancel)?;
        Ok(stdout
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| root.join(bytes_to_path(s)))
            .collect())
    }

    fn rev_parse_line(&self, root: &Path, arg: &str, cancel: &Cancel) -> Option<String> {
        let mut command = self.command(root);
        command.args(["--no-optional-locks", "rev-parse", arg]);
        let stdout = self.run(&mut command, STATUS_TIMEOUT, cancel).ok()?;
        let text = String::from_utf8_lossy(&stdout).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }

    fn rev_parse_path(&self, root: &Path, flag: &str, cancel: &Cancel) -> Option<PathBuf> {
        let text = self.rev_parse_line(root, flag, cancel)?;
        Some(crate::host::resolve(root, &text))
    }

    fn is_linked_worktree(&self, root: &Path, cancel: &Cancel) -> bool {
        let Some(git_dir) = self.rev_parse_path(root, "--git-dir", cancel) else {
            return false;
        };
        let Some(common_dir) = self.rev_parse_path(root, "--git-common-dir", cancel) else {
            return false;
        };
        let a = winc_config::files::canonicalize(&git_dir).unwrap_or(git_dir);
        let b = winc_config::files::canonicalize(&common_dir).unwrap_or(common_dir);
        a != b
    }

    fn merge_base_with_main(&self, root: &Path, cancel: &Cancel) -> Option<String> {
        let mut candidates = Vec::new();
        let mut sym = self.command(root);
        sym.args([
            "--no-optional-locks",
            "symbolic-ref",
            "--short",
            "refs/remotes/origin/HEAD",
        ]);
        if let Ok(out) = self.run(&mut sym, STATUS_TIMEOUT, cancel) {
            let name = String::from_utf8_lossy(&out).trim().to_owned();
            if !name.is_empty() {
                candidates.push(name);
            }
        }
        candidates.push("main".to_owned());
        candidates.push("master".to_owned());

        for branch in candidates {
            let mut mb = self.command(root);
            mb.args(["--no-optional-locks", "merge-base", "HEAD", &branch]);
            if let Ok(out) = self.run(&mut mb, STATUS_TIMEOUT, cancel) {
                let oid = String::from_utf8_lossy(&out).trim().to_owned();
                if !oid.is_empty() {
                    return Some(oid);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn run_git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .current_dir(dir)
            .args(args)
            .status()
            .expect("git command failed to spawn");
        assert!(status.success(), "git {:?} failed in {}", args, dir.display());
    }

    fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        run_git(dir, &["init", "-b", "main"]);
        run_git(dir, &["config", "user.name", "Test"]);
        run_git(dir, &["config", "user.email", "test@example.com"]);
        run_git(dir, &["config", "commit.gpgsign", "false"]);
        std::fs::write(dir.join("a.txt"), "line1\nline2\n").unwrap();
        run_git(dir, &["add", "a.txt"]);
        run_git(dir, &["commit", "-m", "init"]);
    }

    #[test]
    fn tracked_edit_and_untracked_match_git_diff_numstat() {
        let base = crate::test_util::scratch("wt-diff-tracked");
        init_repo(&base);
        std::fs::write(base.join("a.txt"), "line1\nchanged\nextra\n").unwrap();
        std::fs::write(base.join("new.txt"), "hello\n").unwrap();

        let git = Git::find(&crate::shell::Shell::default()).expect("git required");
        let summary = git
            .worktree_diff_summary(&base, &Cancel::default())
            .expect("summary");
        assert!(!summary.includes_committed);
        assert_eq!(summary.base_ref, "HEAD");
        assert_eq!(summary.added, 2);
        assert_eq!(summary.deleted, 1);
        assert_eq!(summary.untracked, 1);
        assert_eq!(summary.files.len(), 2);

        let orig = git
            .show_at(&summary.root, &summary.base_ref, &summary.root.join("a.txt"), &Cancel::default())
            .unwrap()
            .unwrap();
        assert_eq!(orig, b"line1\nline2\n");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn linked_worktree_with_commit_falls_back_to_merge_base() {
        let base = crate::test_util::scratch("wt-diff-linked");
        let repo = base.join("repo");
        let wt = base.join("wt");
        init_repo(&repo);
        run_git(
            &repo,
            &["worktree", "add", "-b", "feat", wt.to_str().unwrap()],
        );
        run_git(&wt, &["config", "user.name", "Test"]);
        run_git(&wt, &["config", "user.email", "test@example.com"]);
        run_git(&wt, &["config", "commit.gpgsign", "false"]);
        std::fs::write(wt.join("a.txt"), "line1\nline2\ncommitted\n").unwrap();
        run_git(&wt, &["add", "a.txt"]);
        run_git(&wt, &["commit", "-m", "feat change"]);

        let git = Git::find(&crate::shell::Shell::default()).expect("git required");
        let summary = git
            .worktree_diff_summary(&wt, &Cancel::default())
            .expect("summary");
        assert!(summary.includes_committed);
        assert_ne!(summary.base_ref, "HEAD");
        assert_eq!(summary.added, 1);
        assert_eq!(summary.deleted, 0);
        assert_eq!(summary.untracked, 0);
        assert_eq!(summary.files.len(), 1);

        let _ = std::fs::remove_dir_all(&base);
    }
}
