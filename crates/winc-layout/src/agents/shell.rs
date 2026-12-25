//! Agent 工作台外壳的几何：侧栏的头、命令框、分段控件和底栏，以及主卡片里的路径行和状态行。

use cpui_render::Rect;
use winc_theme::{BUTTON, SCROLLBAR_HIT, SIDEBAR_HEADER, TOP_BAR_END};

use crate::{Layout, SEARCH_WIDTH};

/// 窗口四周和主卡片外的留白（逻辑像素）。
pub const WORKBENCH_GAP: f32 = 9.0;
/// 主卡片标签栏的高度（逻辑像素）。
pub const WORKBENCH_TOP_BAR: f32 = 42.0;
/// 侧栏顶部的高度（逻辑像素，含窗口按钮、工作区名和等待胶囊）。
pub const WORKBENCH_HEADER_H: f32 = 50.0;
/// 侧栏默认宽度（逻辑像素）。
pub const WORKBENCH_SIDEBAR_W: f32 = 264.0;
/// 命令框、分段控件、列表行和底栏按钮离侧栏两侧的距离（逻辑像素）。
pub const SIDE_PAD: f32 = 9.0;
/// 头部与命令框之间的间距（逻辑像素）。
pub const COMMAND_TOP_GAP: f32 = 3.0;
/// 命令框的高度（逻辑像素）。
pub const COMMAND_H: f32 = 32.0;
/// 分段控件的高度（逻辑像素）。
pub const SEGMENT_H: f32 = 30.0;
/// 侧栏底栏的高度（逻辑像素）。
pub const FOOTER_H: f32 = 42.0;
/// 路径行的高度（逻辑像素）。
pub const CRUMB_H: f32 = 28.0;
/// 命令框、分段控件和列表之间的间距（逻辑像素）。
const GAP: f32 = 8.0;

/// 圆点的点击区宽度（逻辑像素）；点本身只有 6。
pub const DOT_HIT: f32 = 20.0;
/// 圆点的点击区高度（逻辑像素）。
pub const DOT_H: f32 = 26.0;
/// 底栏最多直接显示几个圆点，其余收进「⋯」。
pub const MAX_DOTS: usize = 8;

/// 外壳各部分的位置；没有启用 Agent 模块时都是空矩形。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Shell {
    /// 侧栏最上面一行：窗口按钮、工作区名、等你处理的数量。
    pub header: Rect,
    /// 打开命令面板的输入框。
    pub command: Rect,
    /// `Agent / 文件` 分段控件；临时页面时是「返回」。
    pub segment: Rect,
    /// 文件列表上方的「只看改动的文件」；不在文件列表时为空矩形。
    pub changed: Rect,
    /// 侧栏最下面一行：设置、工作区圆点、添加。
    pub footer: Rect,
    /// 标签栏右端的「并排」按钮；不能并排时为空矩形。
    pub split: Rect,
}

/// 侧栏列表从哪里开始（逻辑像素，窗口坐标）。
pub const LIST_TOP: f32 = WORKBENCH_HEADER_H + COMMAND_TOP_GAP + COMMAND_H + GAP + SEGMENT_H + GAP;

impl Layout {
    /// 计算启用 Agent 工作台时的窗口布局：侧栏通高贴边、四周留 [`WORKBENCH_GAP`] 露出底色，
    /// 侧栏开关位于主卡片标签栏左端。
    #[must_use]
    pub fn compute_workbench(
        width: f32,
        height: f32,
        panel_width: f32,
        shown: f32,
        search_rows: (f32, f32),
        gutter_width: f32,
        left_end: f32,
    ) -> Layout {
        let window = Rect::new(0.0, 0.0, width, height);
        let gap = WORKBENCH_GAP;
        let body_h = (height - gap).max(0.0);

        let min_w = crate::agent_min_panel_width();
        let full_w = panel_width
            .max(min_w)
            .min((width - 320.0).max(min_w))
            .round();
        let visible_w = (full_w * shown.clamp(0.0, 1.0)).round();
        let side_x = visible_w - full_w;
        let sidebar = Rect::new(side_x, 0.0, full_w, height);
        let splitter_w = if shown >= 1.0 { 6.0 } else { 0.0 };
        let splitter = Rect::new(visible_w - 3.0, 0.0, splitter_w, height);

        let main_x = visible_w.max(gap);
        let main_w = (width - gap - main_x).max(0.0);
        let top_bar = Rect::new(main_x, gap, main_w, WORKBENCH_TOP_BAR);

        let button_y = top_bar.y + (top_bar.h - BUTTON) / 2.0;
        let btn_x = (top_bar.x + 8.0).max(left_end + 8.0);
        let sidebar_button = Rect::new(btn_x, button_y, BUTTON, BUTTON);
        let tabs_x = sidebar_button.right() + 6.0;
        let tabs = Rect::new(
            tabs_x,
            top_bar.y,
            (top_bar.right() - 8.0 - tabs_x).max(0.0),
            WORKBENCH_TOP_BAR,
        );

        let editor_top = top_bar.bottom();
        let editor = Rect::new(main_x, editor_top, main_w, (body_h - editor_top).max(0.0));
        let gutter = Rect::new(editor.x, editor.y, gutter_width, editor.h);
        let text = Rect::new(
            gutter.right(),
            editor.y,
            (editor.w - gutter_width).max(0.0),
            editor.h,
        );

        let search = if search_rows.0 > 0.0 {
            let w = SEARCH_WIDTH.min(editor.w - 48.0).max(0.0);
            Rect::new(
                editor.right() - SCROLLBAR_HIT - 8.0 - w,
                editor.y + 8.0,
                w,
                search_rows.0 + search_rows.1,
            )
        } else {
            Rect::default()
        };

        let mut layout = Layout {
            window,
            shell: Shell::default(),
            crumb: Rect::default(),
            sidebar,
            sidebar_header: Rect::default(),
            tree: Rect::default(),
            open_editors: Rect::default(),
            outline: Rect::default(),
            tree_filter: Rect::default(),
            splitter,
            sidebar_button,
            top_bar,
            controls: Rect::default(),
            controls_left: Rect::default(),
            tabs,
            plugin_toolbar: Rect::default(),
            preview: Rect::default(),
            bar_buttons: [Rect::default(); crate::BAR_BUTTONS],
            terminal_return: Rect::default(),
            split: Rect::default(),
            split_divider: Rect::default(),
            editor,
            gutter,
            text,
            minimap: Rect::default(),
            minimap_row_height: winc_theme::MINIMAP_ROW,
            search,
            search_find_h: search_rows.0,
            picker: Rect::default(),
            status: Rect::new(0.0, body_h, width, gap),
            terminal: Rect::default(),
            terminal_divider: Rect::default(),
            other_terminal: Rect::default(),
            other_terminal_divider: Rect::default(),
            plugin_panel: Rect::default(),
            plugin_panel_divider: Rect::default(),
            column: Rect::default(),
            git_panel: Rect::default(),
            git_divider: Rect::default(),
        };
        layout.place_shell_top();
        layout
    }

    /// 侧栏内容（各视图）的上沿：启用 Agent 模块时在分段控件下面，否则在顶栏下面。
    #[must_use]
    pub fn sidebar_top(&self) -> f32 {
        if self.shell.header.h > 0.0 {
            LIST_TOP
        } else {
            TOP_BAR_END
        }
    }

    /// 排布侧栏外壳的上半部分，各视图的内容随之下移。
    pub fn place_shell_top(&mut self) {
        let side = self.sidebar;
        let inner_x = side.x + SIDE_PAD;
        let inner_w = (side.w - 2.0 * SIDE_PAD).max(0.0);
        self.shell.header = Rect::new(side.x, side.y, side.w, WORKBENCH_HEADER_H);
        let cmd_y = self.shell.header.bottom() + COMMAND_TOP_GAP;
        self.shell.command = Rect::new(inner_x, cmd_y, inner_w, COMMAND_H);
        let seg_y = self.shell.command.bottom() + GAP;
        self.shell.segment = Rect::new(inner_x, seg_y, inner_w, SEGMENT_H);
        self.sidebar_header = Rect::new(side.x, LIST_TOP, side.w, SIDEBAR_HEADER);
        let y = self.sidebar_header.bottom();
        self.tree = Rect::new(side.x, y, side.w, (side.bottom() - y).max(0.0));
    }

    /// 在文件树上沿划出「只看改动的文件」一行。
    pub fn place_shell_changed(&mut self) {
        const H: f32 = 28.0;
        let tree = self.tree;
        self.shell.changed = Rect::new(
            tree.x + SIDE_PAD,
            tree.y,
            (tree.w - 2.0 * SIDE_PAD).max(0.0),
            H,
        );
        self.tree.y += H + 4.0;
        self.tree.h = (tree.h - H - 4.0).max(0.0);
    }

    /// 在侧栏下沿划出底栏；Git 面板等占用窗口下方的部分排好以后调用。
    pub fn place_shell_footer(&mut self) {
        let side = self.sidebar;
        let h = FOOTER_H.min(side.h);
        self.shell.footer = Rect::new(side.x, side.bottom() - h, side.w, h);
        self.sidebar.h -= h;
        self.tree.h = (self.sidebar.bottom() - self.tree.y).max(0.0);
    }

    /// 在主卡片下沿划出高 `h` 的状态行；`h` 为 0 时没有状态行。
    pub fn place_card_status(&mut self, h: f32) {
        let e = self.editor;
        let h = h.min(e.h).max(0.0);
        self.status = Rect::new(e.x, e.bottom() - h, e.w, h);
        for rect in [&mut self.editor, &mut self.gutter, &mut self.text] {
            rect.h = (rect.h - h).max(0.0);
        }
    }
}

/// 底栏里各部分的位置。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FooterParts {
    /// 设置按钮。
    pub settings: Rect,
    /// 各圆点的点击区。
    pub dots: Vec<Rect>,
    /// 放不下时的「⋯」。
    pub more: Option<Rect>,
    /// 添加工作区。
    pub add: Rect,
}

/// 排布底栏：两端是按钮，圆点在中间；放不下或多于 [`MAX_DOTS`] 个时收进「⋯」。
#[must_use]
pub fn footer_parts(footer: Rect, count: usize) -> FooterParts {
    const BTN: f32 = 28.0;
    const PAD_BOTTOM: f32 = 6.0;
    let band_h = (footer.h - PAD_BOTTOM).max(0.0);
    let y = (footer.y + (band_h - BTN) / 2.0).round();
    let settings = Rect::new(footer.x + SIDE_PAD, y, BTN, BTN);
    let add = Rect::new(footer.right() - SIDE_PAD - BTN, y, BTN, BTN);
    let room = (add.x - settings.right() - 8.0).max(0.0);
    let fit = (room / DOT_HIT).floor() as usize;
    let most = fit.min(MAX_DOTS);
    let (shown, folded) = if count <= most {
        (count, false)
    } else {
        (most.saturating_sub(1), true)
    };
    let slots = shown + usize::from(folded);
    let mid = (settings.right() + add.x) / 2.0;
    let x0 = (mid - slots as f32 * DOT_HIT / 2.0).round();
    let dot_y = (footer.y + (band_h - DOT_H) / 2.0).round();
    let slot = |i: usize| Rect::new(x0 + i as f32 * DOT_HIT, dot_y, DOT_HIT, DOT_H);
    FooterParts {
        settings,
        dots: (0..shown).map(slot).collect(),
        more: folded.then(|| slot(shown)),
        add,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footer_folds_extra_dots() {
        let footer = Rect::new(0.0, 758.0, WORKBENCH_SIDEBAR_W, FOOTER_H);
        let few = footer_parts(footer, 4);
        assert_eq!((few.dots.len(), few.more), (4, None));
        let many = footer_parts(footer, 20);
        assert!(many.dots.len() < MAX_DOTS);
        let more = many.more.unwrap();
        assert!(many.dots[0].x >= many.settings.right());
        assert!(more.right() <= many.add.x);
    }

    #[test]
    fn compute_workbench_aligns_sidebar_and_main_card() {
        let open = Layout::compute_workbench(
            1280.0,
            800.0,
            WORKBENCH_SIDEBAR_W,
            1.0,
            (0.0, 0.0),
            50.0,
            76.0,
        );
        assert_eq!(open.sidebar, Rect::new(0.0, 0.0, 264.0, 800.0));
        assert_eq!(open.shell.command.x, SIDE_PAD);
        assert_eq!(open.shell.segment.x, SIDE_PAD);
        assert_eq!(open.shell.command.right(), 264.0 - SIDE_PAD);
        assert_eq!(open.top_bar.x, 264.0);
        assert_eq!(open.top_bar.y, WORKBENCH_GAP);
        assert_eq!(open.top_bar.h, WORKBENCH_TOP_BAR);
        assert_eq!(open.top_bar.right(), 1280.0 - WORKBENCH_GAP);
        assert_eq!(open.editor.bottom(), 800.0 - WORKBENCH_GAP);
        assert!(
            open.top_bar
                .contains(open.sidebar_button.x + 2.0, open.sidebar_button.y + 2.0)
        );

        let collapsed = Layout::compute_workbench(
            1280.0,
            800.0,
            WORKBENCH_SIDEBAR_W,
            0.0,
            (0.0, 0.0),
            50.0,
            76.0,
        );
        assert_eq!(collapsed.top_bar.x, WORKBENCH_GAP);
        assert!(collapsed.sidebar_button.x >= 76.0 + 8.0);
        assert!(collapsed.tabs.x > collapsed.sidebar_button.right());
    }
}
