//! 无侵入 Git shadow repo 代码快照存储（对齐 Alma `checkpoints` 引擎）。
//!
//! 每个工作仓库在独立缓存目录下维护一个 bare shadow repo，通过 `objects/info/alternates`
//! 复用原仓库对象库，不触碰原仓库的 `.git/index` 与提交历史。

use std::collections::HashMap;
use std::fs::{self, OpenOptions};

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use winc_config::Json;

/// 跳过大于 8 MiB 的未跟踪文件，防止把构建产物或模型权重写进快照。
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// 超过此未跟踪文件数时跳过本次快照。
const MAX_UNTRACKED: usize = 20_000;
/// 每个仓库最多保留的快照记录条数。
const MAX_ENTRIES: usize = 400;
/// 单仓库软上限。超限时加速淘汰旧快照，至少保留最近两条以便撤销。
const CACHE_KIB: u64 = 1024 * 1024;
/// 同仓库连续快照的防抖窗口（毫秒）。
const DEBOUNCE_MS: i64 = 1_500;

/// 一条已记录的工作区代码快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// 快照创建的 Unix 毫秒时间戳。
    pub at_ms: i64,
    /// `git write-tree` 生成的 tree SHA。
    pub tree: String,
    /// 发送前快照所属会话。安全副本和非对话触发的自动快照不参与消息匹配。
    pub session: Option<String>,
}

/// 工作区恢复到目标快照时的变更摘要。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CheckpointDiff {
    /// 发生变更的文件数量。
    pub files: usize,
    /// 增加的行数。
    pub insertions: usize,
    /// 删除的行数。
    pub deletions: usize,
    /// 前若干个变更文件路径（最多 5 个）。
    pub paths: Vec<String>,
}

/// 执行恢复后返回的结果，包含变动摘要与恢复前自动拍下的安全快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreResult {
    /// 恢复造成的变更统计。
    pub changes: CheckpointDiff,
    /// 恢复前自动保存的工作区安全快照（可用于回滚误操作）。
    pub before: Checkpoint,
}

struct ShadowRepo {
    root: PathBuf,
    shadow: PathBuf,
    git_dir: PathBuf,
    // 从初始化到快照、恢复和对象回收结束，全程独占。跨窗口、跨进程共用。
    _lock: fs::File,
}

/// 按仓库隔离并串行执行的 Git shadow 快照存储。
pub struct CheckpointStore {
    base_dir: PathBuf,

    last: Mutex<HashMap<PathBuf, Checkpoint>>,
}

impl std::fmt::Debug for CheckpointStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckpointStore")
            .field("base_dir", &self.base_dir)
            .finish_non_exhaustive()
    }
}

impl CheckpointStore {
    /// 使用系统缓存目录下的 `checkpoints` 作为默认存储位置。
    #[must_use]
    pub fn default_local() -> Option<Self> {
        Some(Self::new(
            winc_config::files::cache_dir()?.join("checkpoints"),
        ))
    }

    /// 使用指定目录创建快照存储（便于测试隔离）。
    #[must_use]
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,

            last: Mutex::new(HashMap::new()),
        }
    }

    /// 为 `cwd` 所在的 Git 仓库拍摄一次工作区快照；非 Git 目录返回 `Ok(None)`。
    ///
    /// # Errors
    ///
    /// 创建 shadow 仓库或执行 `git` 命令失败时返回错误描述。
    pub fn snapshot(&self, cwd: &Path) -> Result<Option<Checkpoint>, String> {
        let Some(repo) = self.open_repo(cwd)? else {
            return Ok(None);
        };
        let now = now_ms();
        if let Some(prev) = self
            .last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&repo.root)
            .cloned()
            && now - prev.at_ms < DEBOUNCE_MS
        {
            return Ok(Some(prev));
        }
        let Some(snap) = self.take(&repo, now, None, None)? else {
            return Ok(None);
        };
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(repo.root, snap.clone());
        Ok(Some(snap))
    }

    /// 拍摄不防抖的安全快照。任何遗漏或错误均中止回退。
    ///
    /// # Errors
    /// 工作区不可用或无法完整保存时返回错误。
    pub fn snapshot_required(&self, cwd: &Path) -> Result<Checkpoint, String> {
        let repo = self.open_repo(cwd)?.ok_or("not a git worktree")?;
        self.take(&repo, now_ms(), None, None)?
            .ok_or_else(|| "too many untracked files".into())
    }

    /// 为发送到指定会话的消息拍摄独立快照。
    ///
    /// # Errors
    /// Git 操作或写入失败。
    pub fn snapshot_for_session(
        &self,
        cwd: &Path,
        session: String,
    ) -> Result<Option<Checkpoint>, String> {
        let Some(repo) = self.open_repo(cwd)? else {
            return Ok(None);
        };
        self.take(&repo, now_ms(), Some(session), None)
    }

    /// 列出 `cwd` 所在仓库已记录的全部快照（按时间追加顺序）。
    ///
    /// # Errors
    ///
    /// 检查仓库路径失败时返回错误描述。
    pub fn list(&self, cwd: &Path) -> Result<Vec<Checkpoint>, String> {
        let Some(repo) = self.open_repo(cwd)? else {
            return Ok(Vec::new());
        };
        read_entries(&repo.shadow)
    }

    /// 计算将 `cwd` 从当前状态恢复到 `target_tree` 会产生的变更摘要（不落盘）。
    ///
    /// # Errors
    ///
    /// `git` 命令执行失败时返回错误描述。
    pub fn preview_changes(
        &self,
        cwd: &Path,
        target_tree: &str,
    ) -> Result<Option<CheckpointDiff>, String> {
        let Some(repo) = self.open_repo(cwd)? else {
            return Ok(None);
        };
        validate_tree(target_tree)?;
        if !prepare_index(&repo, true)? {
            return Err("too many untracked files".into());
        }
        // intent-to-add 允许 diff 看到新文件，预览不为文件内容写入永久对象。
        let out = run_git(
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "-R",
                "--numstat",
                "--no-renames",
                target_tree,
                "--",
            ],
            &repo.root,
            Some(&repo),
        )?;
        Ok(Some(diff_summary(&out)))
    }

    /// 将 `cwd` 的工作区内容恢复到 `target_tree`。
    ///
    /// 先持久化安全快照并检测未受保护的路径，再通过双树合并更新工作目录。
    ///
    /// # Errors
    ///
    /// 非 Git 仓库、无法拍摄安全快照或 `git read-tree` 失败时返回错误描述。
    pub fn restore(&self, cwd: &Path, target_tree: &str) -> Result<RestoreResult, String> {
        let repo = self
            .open_repo(cwd)?
            .ok_or_else(|| "not a git worktree".to_owned())?;
        validate_tree(target_tree)?;
        let before = self
            .take(&repo, now_ms(), None, Some(target_tree))?
            .ok_or_else(|| "could not snapshot the worktree first".to_owned())?;
        let changes = self.diff(&repo, &before.tree, target_tree)?;
        check_restore_paths(&repo, &before.tree, target_tree)?;
        run_git(
            &["read-tree", "-m", "-u", &before.tree, target_tree],
            &repo.root,
            Some(&repo),
        )?;
        self.last
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&repo.root);
        Ok(RestoreResult { changes, before })
    }

    fn open_repo(&self, cwd: &Path) -> Result<Option<ShadowRepo>, String> {
        if !cwd.exists() {
            return Ok(None);
        }
        let Ok(out) = run_git(
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-dir",
                "--git-common-dir",
            ],
            cwd,
            None,
        ) else {
            return Ok(None);
        };
        let mut lines = out.lines().filter(|l| !l.is_empty());
        let (Some(root), Some(git_dir), Some(common_dir)) =
            (lines.next(), lines.next(), lines.next())
        else {
            return Ok(None);
        };
        if lines.next().is_some() {
            return Err("ambiguous git worktree path".into());
        }
        let root = PathBuf::from(root);
        let git_dir = PathBuf::from(git_dir);
        let common_dir = PathBuf::from(common_dir);
        let shadow = self.base_dir.join(repo_key(&root));

        fs::create_dir_all(&self.base_dir).map_err(|e| e.to_string())?;
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(shadow.with_extension("lock"))
            .map_err(|e| e.to_string())?;
        lock.lock()
            .map_err(|e| format!("lock checkpoint store: {e}"))?;
        if !shadow.join("HEAD").exists() {
            let tmp = self
                .base_dir
                .join(format!("{}.tmp-{}", repo_key(&root), std::process::id()));
            let _ = fs::remove_dir_all(&tmp);
            run_git(
                &["init", "-q", "--bare", &tmp.to_string_lossy()],
                &self.base_dir,
                None,
            )?;
            run_git(
                &[
                    "--git-dir",
                    &tmp.to_string_lossy(),
                    "config",
                    "core.bare",
                    "false",
                ],
                &self.base_dir,
                None,
            )?;
            run_git(
                &[
                    "--git-dir",
                    &tmp.to_string_lossy(),
                    "config",
                    "gc.auto",
                    "0",
                ],
                &self.base_dir,
                None,
            )?;
            let alternates_dir = tmp.join("objects").join("info");
            fs::create_dir_all(&alternates_dir)
                .map_err(|e| format!("create alternates dir: {e}"))?;
            fs::write(
                alternates_dir.join("alternates"),
                format!("{}\n", common_dir.join("objects").to_string_lossy()),
            )
            .map_err(|e| format!("write alternates: {e}"))?;

            fs::write(
                tmp.join("winc-root"),
                format!("{}\n", root.to_string_lossy()),
            )
            .map_err(|e| format!("write winc-root: {e}"))?;
            if let Err(err) = fs::rename(&tmp, &shadow) {
                let _ = fs::remove_dir_all(&tmp);
                return Err(format!("finalize shadow repo: {err}"));
            }
        }
        Ok(Some(ShadowRepo {
            root,
            shadow,
            git_dir,
            _lock: lock,
        }))
    }

    fn take(
        &self,
        repo: &ShadowRepo,
        at_ms: i64,
        session: Option<String>,
        restore_target: Option<&str>,
    ) -> Result<Option<Checkpoint>, String> {
        if !prepare_index(repo, false)? {
            return Ok(None);
        }
        let tree = run_git(&["write-tree"], &repo.root, Some(repo))?
            .trim()
            .to_owned();
        if !(40..=64).contains(&tree.len()) || !tree.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Ok(None);
        }
        let snap = Checkpoint {
            at_ms,
            tree,
            session,
        };
        append_entry(repo, &snap, restore_target)?;
        Ok(Some(snap))
    }

    fn diff(
        &self,
        repo: &ShadowRepo,
        from_tree: &str,
        to_tree: &str,
    ) -> Result<CheckpointDiff, String> {
        if from_tree == to_tree {
            return Ok(CheckpointDiff::default());
        }
        let out = run_git(
            &[
                "diff-tree",
                "-r",
                "--numstat",
                "--no-renames",
                from_tree,
                to_tree,
            ],
            &repo.root,
            Some(repo),
        )?;
        Ok(diff_summary(&out))
    }
}

// read-tree 的双树合并也允许覆盖 ignored 文件。检查目标新增的每条路径，
// 包括被文件/符号链接挡住的父目录和会被文件替换的整棵子目录。
fn check_restore_paths(repo: &ShadowRepo, before: &str, target: &str) -> Result<(), String> {
    let additions = run_git(
        &[
            "diff-tree",
            "-r",
            "--no-renames",
            "--diff-filter=A",
            "--name-only",
            "-z",
            before,
            target,
        ],
        &repo.root,
        Some(repo),
    )?;
    if additions.is_empty() {
        return Ok(());
    }
    let indexed = run_git(&["ls-files", "--cached", "-z"], &repo.root, Some(repo))?;
    let saved: std::collections::HashSet<_> =
        indexed.split_terminator('\0').map(Path::new).collect();
    for rel in additions.split_terminator('\0') {
        let mut path = PathBuf::new();
        for component in Path::new(rel).components() {
            path.push(component);
            let metadata = match fs::symlink_metadata(repo.root.join(&path)) {
                Ok(m) => m,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(e) => return Err(format!("{rel}: {e}")),
            };
            if !metadata.is_dir() {
                if !saved.contains(path.as_path()) {
                    return Err(format!(
                        "unprotected file would be overwritten: {}",
                        path.display()
                    ));
                }
                break;
            }
            if path == Path::new(rel) {
                let mut dirs = vec![path.clone()];
                while let Some(dir) = dirs.pop() {
                    for child in fs::read_dir(repo.root.join(&dir)).map_err(|e| e.to_string())? {
                        let child = child.map_err(|e| e.to_string())?;
                        let item = dir.join(child.file_name());
                        if child.file_type().map_err(|e| e.to_string())?.is_dir() {
                            dirs.push(item);
                        } else if !saved.contains(item.as_path()) {
                            return Err(format!(
                                "unprotected file would be overwritten: {}",
                                item.display()
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn validate_tree(tree: &str) -> Result<(), String> {
    if !matches!(tree.len(), 40 | 64) || !tree.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid checkpoint tree".into());
    }
    Ok(())
}

// 每次从真实索引重建，避免旧 shadow 索引继续跟踪后来被忽略的文件。
// 在真实仓库枚举新增文件以尊重本地排除规则，按字面路径加入，不持久化大小过滤规则。
fn prepare_index(repo: &ShadowRepo, preview: bool) -> Result<bool, String> {
    let index = repo.shadow.join("index");
    let real = repo.git_dir.join("index");
    match fs::File::open(&real) {
        Ok(mut input) => {
            let modified = input
                .metadata()
                .and_then(|m| m.modified())
                .map_err(|e| e.to_string())?;
            let mut output = fs::File::create(&index).map_err(|e| e.to_string())?;
            std::io::copy(&mut input, &mut output).map_err(|e| e.to_string())?;
            output.set_modified(modified).map_err(|e| e.to_string())?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            run_git(&["read-tree", "--empty"], &repo.root, Some(repo))?;
        }
        Err(e) => return Err(format!("read git index: {e}")),
    }
    let untracked = run_git(
        &["ls-files", "-o", "--exclude-standard", "-z"],
        &repo.root,
        None,
    )?;
    let mut paths = Vec::new();
    for (i, rel) in untracked.split_terminator('\0').enumerate() {
        if i >= MAX_UNTRACKED {
            return Ok(false);
        }
        let metadata =
            fs::symlink_metadata(repo.root.join(rel)).map_err(|e| format!("{rel}: {e}"))?;
        if metadata.is_file() && metadata.len() > MAX_FILE_BYTES {
            continue;
        }
        if metadata.is_dir() {
            continue;
        }
        paths.extend_from_slice(rel.as_bytes());
        paths.push(0);
    }
    if !preview {
        run_git(&["add", "-u", "--", "."], &repo.root, Some(repo))?;
    }
    if !paths.is_empty() {
        let list = repo.shadow.join("new-paths");
        fs::write(&list, paths).map_err(|e| e.to_string())?;
        let mut args = vec!["--literal-pathspecs", "add", "-f", "--pathspec-file-nul"];
        if preview {
            args.push("-N");
        }
        let flag = format!("--pathspec-from-file={}", list.display());
        args.push(&flag);
        let result = run_git(&args, &repo.root, Some(repo));
        let _ = fs::remove_file(list);
        result?;
    }
    Ok(true)
}

fn diff_summary(out: &str) -> CheckpointDiff {
    let mut summary = CheckpointDiff::default();
    for line in out.lines() {
        let mut parts = line.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        summary.files += 1;
        if let Ok(n) = add.parse::<usize>() {
            summary.insertions += n;
        }
        if let Ok(n) = del.parse::<usize>() {
            summary.deletions += n;
        }
        if summary.paths.len() < 5 {
            summary.paths.push(path.to_owned());
        }
    }
    summary
}

/// 在快照列表中选择满足 `after_ms <= at < before_ms` 的最新一条（对齐 Alma `wnt`）。
#[must_use]
pub fn match_checkpoint(
    list: &[Checkpoint],
    after_ms: Option<i64>,
    before_ms: Option<i64>,
) -> Option<&Checkpoint> {
    let (Some(start), Some(end)) = (after_ms, before_ms) else {
        return None;
    };
    let mut best: Option<&Checkpoint> = None;
    for item in list {
        if item.at_ms < start {
            continue;
        }
        if item.at_ms >= end {
            continue;
        }
        if best.is_none_or(|prev| item.at_ms >= prev.at_ms) {
            best = Some(item);
        }
    }
    best
}

/// 计算一条用户消息对应的代码快照时间窗口（对齐 Alma `_nt`）。
#[must_use]
pub fn checkpoint_window(
    timestamp_ms: Option<i64>,
    activity_before_ms: Option<i64>,
    activity_after_ms: Option<i64>,
) -> (Option<i64>, Option<i64>) {
    let Some(ts) = timestamp_ms else {
        return (None, None);
    };
    let earliest = ts.saturating_sub(5 * 60_000);
    let latest = ts.saturating_add(1);
    (
        Some(activity_before_ms.unwrap_or(earliest).max(earliest)),
        Some(activity_after_ms.unwrap_or(latest).min(latest)),
    )
}

fn entries_file(shadow: &Path) -> PathBuf {
    shadow.join("checkpoints.jsonl")
}

// 无法读取完整清单时不要覆写或回收对象，保留用户的恢复点。
fn read_entries(shadow: &Path) -> Result<Vec<Checkpoint>, String> {
    let text = match fs::read_to_string(entries_file(shadow)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("read checkpoints: {e}")),
    };
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let json = Json::parse(line).ok_or("invalid checkpoint record")?;
            let at_ms = json
                .get("at")
                .and_then(Json::as_number)
                .ok_or("invalid checkpoint timestamp")? as i64;
            let tree = json
                .get("tree")
                .and_then(Json::as_str)
                .ok_or("missing checkpoint tree")?;
            validate_tree(tree)?;
            Ok(Checkpoint {
                at_ms,
                tree: tree.to_owned(),
                session: json
                    .get("session")
                    .and_then(Json::as_str)
                    .map(str::to_owned),
            })
        })
        .collect()
}

fn append_entry(
    repo: &ShadowRepo,
    entry: &Checkpoint,
    restore_target: Option<&str>,
) -> Result<(), String> {
    let shadow = &repo.shadow;
    let mut entries = read_entries(shadow)?;
    let git = |args: &[&str]| run_git(args, &repo.root, Some(repo));
    // Git 不会遍历 jsonl。先用 ref 固定 tree，成功替换清单后才可清理过期对象。
    git(&[
        "update-ref",
        &format!("refs/winc/{}", entry.tree),
        &entry.tree,
    ])?;
    entries.push(entry.clone());
    let usage: u64 = git(&["count-objects", "-v"])?
        .lines()
        .filter_map(|line| {
            line.strip_prefix("size: ")
                .or_else(|| line.strip_prefix("size-pack: "))?
                .parse::<u64>()
                .ok()
        })
        .sum();
    let limit = if usage > CACHE_KIB {
        (entries.len() / 2).max(2)
    } else {
        MAX_ENTRIES
    };
    if entries.len() > limit {
        let drop = entries.len() - limit;
        entries.drain(..drop);
    }
    let mut buf = String::new();
    for item in &entries {
        let line = Json::object([
            (
                "session",
                item.session.clone().map_or(Json::Null, Json::String),
            ),
            ("at", Json::Number(item.at_ms as f64)),
            ("tree", Json::String(item.tree.clone())),
        ])
        .compact();
        buf.push_str(&line);
        buf.push('\n');
    }
    let file = entries_file(shadow);
    let tmp = shadow.join(format!("checkpoints.tmp-{}", std::process::id()));
    fs::write(&tmp, buf).map_err(|e| format!("write checkpoints: {e}"))?;
    fs::rename(&tmp, &file).map_err(|e| format!("rename checkpoints: {e}"))?;
    // 分批清理，避免每次保存都扫描对象库。旧版只有 jsonl 的记录先补齐 refs。
    let marker = shadow.join("last-prune");
    let stale = fs::metadata(&marker)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_none_or(|d| d.as_secs() >= 3600);
    if stale || entries.len() == limit {
        let refs = git(&["for-each-ref", "--format=%(refname:strip=2)", "refs/winc/"])?;
        let existing: std::collections::HashSet<_> = refs.lines().collect();
        // 安全副本可能刚好把正在恢复的目标挤出清单。本轮回收必须保留目标树。
        let keep: std::collections::HashSet<_> = entries
            .iter()
            .map(|e| e.tree.as_str())
            .chain(restore_target)
            .collect();
        if stale || usage > CACHE_KIB || existing.len() > keep.len() + 16 {
            for tree in keep.difference(&existing) {
                validate_tree(tree)?;
                git(&["update-ref", &format!("refs/winc/{tree}"), tree])?;
            }
            for tree in existing.difference(&keep) {
                git(&["update-ref", "-d", &format!("refs/winc/{tree}")])?;
            }
            git(&["prune", "--expire=now"])?;
            fs::write(marker, []).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn run_git(args: &[&str], cwd: &Path, shadow: Option<&ShadowRepo>) -> Result<String, String> {
    let mut cmd = Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    if let Some(repo) = shadow {
        cmd.env("GIT_DIR", &repo.shadow)
            .env("GIT_WORK_TREE", &repo.root)
            .env("GIT_INDEX_FILE", repo.shadow.join("index"));
    }
    let out = cmd
        .output()
        .map_err(|e| format!("git {}: {e}", args.first().copied().unwrap_or("")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "git {}: {}",
            args.first().copied().unwrap_or(""),
            stderr.trim()
        ));
    }
    if args.first() == Some(&"ls-files") && !out.stderr.is_empty() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    String::from_utf8(out.stdout).map_err(|_| "non UTF-8 Git path or output".into())
}

/// 生成稳定的 20 位十六进制仓库目录名（使用双 FNV-1a 64-bit，无外部依赖）。
fn repo_key(root: &Path) -> String {
    let bytes = root.to_string_lossy().into_owned().into_bytes();
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for b in bytes {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0100_0000_01b3);
        h2 ^= u64::from(b.rotate_left(3));
    }
    format!("{h1:016x}{:04x}", h2 & 0xffff)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn init_repo(dir: &Path) {
        let run = |args: &[&str]| {
            let ok = Command::new("git")
                .args(args)
                .current_dir(dir)
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?} failed");
        };
        run(&["init", "-q"]);
        run(&["config", "user.email", "test@example.com"]);
        run(&["config", "user.name", "Test"]);
        fs::write(dir.join("a.txt"), "one\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-q", "-m", "init"]);
    }

    fn test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winc-agent-ckpt-{}-{}-{name}",
            std::process::id(),
            now_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn shadow_checkpoint_snapshot_preview_and_restore() {
        let repo = test_dir("repo");
        let store_dir = test_dir("store");
        init_repo(&repo);

        let store = CheckpointStore::new(store_dir.clone());
        let first = store
            .snapshot(&repo)
            .unwrap()
            .expect("should snapshot git repo");

        // 修改已有文件并创建未跟踪文件。
        fs::write(repo.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        fs::write(repo.join("new.txt"), "temp\n").unwrap();

        let preview = store
            .preview_changes(&repo, &first.tree)
            .unwrap()
            .expect("diff should exist");
        assert_eq!(preview.files, 2);
        assert!(preview.paths.iter().any(|p| p == "a.txt"));
        assert!(preview.paths.iter().any(|p| p == "new.txt"));

        // 恢复到 first，应还原 a.txt 并移除未跟踪的 new.txt，同时留下安全快照 before。
        let restored = store.restore(&repo, &first.tree).unwrap();
        assert_eq!(restored.changes.files, 2);
        assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "one\n");
        assert!(!repo.join("new.txt").exists());

        // 用安全快照 before 可再次回到修改后的状态。
        store.restore(&repo, &restored.before.tree).unwrap();
        assert_eq!(
            fs::read_to_string(repo.join("a.txt")).unwrap(),
            "one\ntwo\nthree\n"
        );
        assert!(repo.join("new.txt").exists());

        // 非 git 目录返回 Ok(None)。
        let plain = test_dir("plain");
        assert!(store.snapshot(&plain).unwrap().is_none());

        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&store_dir);
        let _ = fs::remove_dir_all(&plain);
    }

    #[test]
    fn restore_refuses_to_overwrite_unsaved_paths() {
        for kind in ["ignored", "large", "directory", "parent"] {
            let root = test_dir(kind);
            let repo = root.join("repo");
            fs::create_dir(&repo).unwrap();
            init_repo(&repo);
            let store = CheckpointStore::new(root.join("cache"));
            let path = repo.join("settings.local");
            if kind == "parent" {
                fs::create_dir(&path).unwrap();
                fs::write(path.join("child"), "default").unwrap();
            } else {
                fs::write(&path, "default").unwrap();
            }
            let target = store.snapshot(&repo).unwrap().unwrap();
            if kind == "parent" {
                fs::remove_dir_all(&path).unwrap();
            } else {
                fs::remove_file(&path).unwrap();
            }
            if kind != "large" {
                fs::write(repo.join(".gitignore"), "settings.local\n").unwrap();
            }
            store.preview_changes(&repo, &target.tree).unwrap();
            let protected = if kind == "directory" {
                fs::create_dir(&path).unwrap();
                path.join("child")
            } else {
                path.clone()
            };
            fs::write(&protected, "irreplaceable").unwrap();
            if kind == "large" {
                OpenOptions::new()
                    .write(true)
                    .open(&protected)
                    .unwrap()
                    .set_len(MAX_FILE_BYTES + 1)
                    .unwrap();
            }
            let before = fs::read(&protected).unwrap();
            let err = store.restore(&repo, &target.tree).expect_err(kind);
            assert!(err.contains("settings.local"), "{kind}: {err}");
            assert_eq!(fs::read(protected).unwrap(), before);
            assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "one\n");
            fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn required_snapshot_bypasses_debounce_and_refs_protect_retained_trees() {
        let root = test_dir("safety");
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let store = CheckpointStore::new(root.join("cache"));
        let old = store.snapshot(&repo).unwrap().unwrap();
        fs::write(repo.join("a.txt"), "user change").unwrap();
        let safety = store.snapshot_required(&repo).unwrap();
        assert_ne!(safety.tree, old.tree);
        let shadow = store.open_repo(&repo).unwrap().unwrap().shadow;
        fs::write(entries_file(&shadow), "").unwrap();
        fs::remove_file(shadow.join("last-prune")).unwrap();
        fs::write(repo.join("a.txt"), "new").unwrap();
        let fresh = store
            .snapshot_for_session(&repo, "s1".into())
            .unwrap()
            .unwrap();
        assert_eq!(store.list(&repo).unwrap(), vec![fresh.clone()]);
        let sr = store.open_repo(&repo).unwrap().unwrap();
        assert!(run_git(&["cat-file", "-e", &safety.tree], &repo, Some(&sr)).is_err());
        run_git(&["cat-file", "-e", &fresh.tree], &repo, Some(&sr)).unwrap();
        drop(sr);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn incomplete_shadow_returns_error_without_relocking() {
        let root = test_dir("incomplete");
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let store = CheckpointStore::new(root.join("cache"));
        let shadow = store.open_repo(&repo).unwrap().unwrap().shadow;
        fs::remove_file(shadow.join("HEAD")).unwrap();
        assert!(store.open_repo(&repo).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn restore_keeps_target_alive_when_safety_snapshot_evicts_it() {
        let root = test_dir("eviction");
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let store = CheckpointStore::new(root.join("cache"));
        let file = repo.join("a.txt");
        fs::write(&file, "oldest").unwrap();
        let target = store.snapshot_required(&repo).unwrap();
        fs::write(&file, "newer").unwrap();
        store.snapshot_required(&repo).unwrap();
        let shadow = store.open_repo(&repo).unwrap().unwrap().shadow;
        let manifest = entries_file(&shadow);
        let entries = fs::read_to_string(&manifest).unwrap();
        let last = entries.lines().last().unwrap();
        fs::write(
            manifest,
            format!("{entries}{}", format!("{last}\n").repeat(MAX_ENTRIES - 2)),
        )
        .unwrap();
        fs::remove_file(shadow.join("last-prune")).unwrap();
        fs::write(&file, "current").unwrap();
        store.restore(&repo, &target.tree).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), "oldest");
        assert!(!store.list(&repo).unwrap().contains(&target));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn damaged_manifest_blocks_write_and_preserves_worktree() {
        let root = test_dir("manifest");
        let repo = root.join("repo");
        fs::create_dir(&repo).unwrap();
        init_repo(&repo);
        let store = CheckpointStore::new(root.join("cache"));
        let target = store.snapshot_required(&repo).unwrap();
        let shadow = store.open_repo(&repo).unwrap().unwrap().shadow;
        fs::write(entries_file(&shadow), "torn").unwrap();
        fs::write(repo.join("a.txt"), "unsaved").unwrap();
        assert!(store.restore(&repo, &target.tree).is_err());
        assert_eq!(fs::read_to_string(repo.join("a.txt")).unwrap(), "unsaved");
        assert_eq!(fs::read_to_string(entries_file(&shadow)).unwrap(), "torn");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn match_checkpoint_picks_latest_in_window() {
        let list = vec![
            Checkpoint {
                session: None,
                at_ms: 100,
                tree: "t1".into(),
            },
            Checkpoint {
                session: None,
                at_ms: 200,
                tree: "t2".into(),
            },
            Checkpoint {
                session: None,
                at_ms: 350,
                tree: "t3".into(),
            },
        ];
        assert_eq!(
            match_checkpoint(&list, Some(100), Some(300)).map(|c| c.tree.as_str()),
            Some("t2")
        );
        assert_eq!(match_checkpoint(&list, None, None), None);
        assert_eq!(checkpoint_window(None, Some(1), Some(2)), (None, None));
        assert_eq!(match_checkpoint(&list, Some(360), None), None);
        assert_eq!(
            checkpoint_window(Some(600_000), None, Some(700_000)),
            (Some(300_000), Some(600_001))
        );
    }
}
