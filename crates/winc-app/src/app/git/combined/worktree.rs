//! 合并差异标签显示某个独立 Git 工作树的改动（不切换当前窗口的工作区目录）。

use winc_editor::git::WorktreeChangedFile;

use super::*;

/// 合并差异标签中正在查看的工作树来源。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WorktreeSource {
    /// 目标工作树根目录（规范化路径）。
    pub(crate) root: PathBuf,
    /// 对比基点引用或提交号（默认 `HEAD`，独立工作树含已提交改动时为合并基点）。
    pub(crate) base_ref: String,
    /// 标签标题。
    pub(crate) title: String,
    /// 是否包含已提交改动。
    pub(crate) includes_committed: bool,
    /// 合计 `(新增, 删除)` 行数。
    pub(crate) lines: (usize, usize),
}

impl App {
    /// 合并差异标签正在显示的工作树；没有打开或显示其他来源时为 `None`。
    pub(crate) fn combined_worktree(&self) -> Option<&WorktreeSource> {
        self.combined_index()?;
        self.combined_tab()?.source.worktree()
    }

    /// 在合并差异标签中打开 `root` 工作树相对 `base_ref` 的全部改动，绝不切换当前窗口的目录。
    pub(in crate::app) fn open_worktree_diff_tab(
        &mut self,
        root: PathBuf,
        base_ref: String,
        includes_committed: bool,
        files: Vec<WorktreeChangedFile>,
    ) {
        let name = winc_editor::display_name(&root).into_owned();
        let title = if includes_committed {
            format!("{name} · {}", t!("agents-changes-committed"))
        } else {
            name
        };
        let index = match self.combined_index() {
            Some(index) => index,
            None => {
                let preview = (self.git.commit.preview)
                    .and_then(|id| self.editor.documents.iter().position(|d| d.id == id));
                preview.unwrap_or_else(|| self.editor.show_output(&title, ""))
            }
        };
        self.activate_tab(index);
        self.start_combined_in(index);
        let Some(tab) = self.git.combined.as_mut() else {
            return;
        };
        let lines = files
            .iter()
            .fold((0usize, 0usize), |(a, d), f| (a + f.added, d + f.deleted));
        tab.source = Source::Worktree(WorktreeSource {
            root,
            base_ref,
            title,
            includes_committed,
            lines,
        });
        tab.sections.clear();
        for file in files {
            tab.next_id += 1;
            tab.sections.push(Section {
                id: tab.next_id,
                path: file.path,
                from: None,
                kind: DiffKind::Whole,
                change: file.change,
                body: Body::Waiting,
                folded: false,
                stale: true,
                running: false,
                revision: None,
                stamp: None,
            });
        }
        tab.generation += 1;
        self.pump_combined();
        self.sync_combined_title();
        self.relayout();
        self.request_redraw();
    }

    /// 在后台比较 `Source::Worktree` 中的第 `i` 段。
    pub(super) fn compare_worktree_section(&mut self, i: usize) {
        let Some(tab) = self.git.combined.as_mut() else {
            return;
        };
        let Source::Worktree(source) = &tab.source else {
            return;
        };
        let Some(section) = tab.sections.get_mut(i) else {
            return;
        };
        section.stale = false;
        section.running = true;
        let root = source.root.clone();
        let base_ref = source.base_ref.clone();
        let path = section.path.clone();
        let change = section.change;
        let sender = tab.results.0.clone();
        let indent_heuristic = self.editor.diff_indent_heuristic;
        self.spawn_git(UserEvent::GitCombined, move |tool| {
            let view = match &tool {
                Ok(git) => {
                    if change == Change::Untracked {
                        let name = winc_editor::display_name(&path).into_owned();
                        let language = winc_syntax::detect(&name);
                        let link = winc_backend::fs::symlink_metadata(&path)
                            .is_ok_and(|m| m.is_symlink());
                        super::diffs::optional_worktree_text(&path, &name, link).map(|opt| {
                            let new_text = opt.map_or_else(String::new, |(text, _)| text);
                            let left = winc_editor::diff_view::DiffSide::new(
                                String::new(),
                                "",
                                None,
                                language,
                            )
                            .with_missing(true);
                            let right = winc_editor::diff_view::DiffSide::new(
                                t!("git-diff-side-worktree"),
                                &new_text,
                                Some(path.clone()),
                                language,
                            );
                            let mut v = DiffView::new_with(left, right, indent_heuristic);
                            v.snapshot_path = Some(path.clone());
                            v
                        })
                    } else {
                        crate::app::git::log::local_diff(
                            git,
                            &root,
                            &base_ref,
                            &path,
                            &path,
                            indent_heuristic,
                        )
                    }
                }
                Err(e) => Err(unusable(e)),
            };
            let _ = sender.send(Arrival::Compared(Compared {
                root,
                path,
                kind: DiffKind::Whole,
                revision: None,
                stamp: None,
                view,
            }));
        });
    }

    /// 合并差异标签在工作树模式下的标题。
    pub(super) fn worktree_title(&self) -> Option<String> {
        Some(self.combined_tab()?.source.worktree()?.title.clone())
    }
}
