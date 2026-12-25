# 改动计划：Noel 工作台布局

- 设计稿：同目录的 `noel-workbench.html`（顶部控制条的「大量数据」可以看内容多时的样子）
- 基线：`306de1ba8`，分支 `release/20261224`
- 渲染库：`cpui-render` 0.4.3
- 路径省略 `crates/` 前缀；`app/`、`view/` 指 `winc-app/src/` 下的目录
- 行号对应基线，改动后会漂移，以函数名为准
- 标「待验证」的是推断，其余已对照源码。本计划只读过代码，没有编译或运行

## 1. 目标与范围

| 设计 | 现在 | 改后 |
| --- | --- | --- |
| 切换工作区 | 左侧 64px 工作区栏 | 侧栏底部圆点，加双指横滑 |
| 子 agent | 右侧派发树面板 | 嵌在侧栏的父任务下 |
| 侧栏 | 模式图标 + 当前视图 | `Agent / 文件` 二选一，占满整栏 |
| 主区域 | 标签栏 + 编辑区 + 窗口底部状态栏 | 一张卡片，状态行在卡片内 |
| 会话标签 | 同一主任务下，每个子 agent 各开一个 | 固定一个，换 agent 时原地替换 |
| 并排 | 「终端 + 改动」专用 | `⌘\` 切换「会话 + 代码」，默认关闭 |
| 窗口底色 | 纯色 `frame_bg` | 每个工作区一种渐变 |
| 等待提示 | 侧栏横条 + 状态栏 | 侧栏顶部一处，统计所有工作区 |

**只在 Agent 模块开启时生效**（`agents_enabled()`）。模块关闭时，现有布局和快照不变，这也是每一步的回归底线。

不做：在侧栏里直接审批、把改动归到具体的子 agent、费用统计。`hc` 目前的接口没有提供这些数据。

## 2. 设计稿没覆盖、需要先定的事

设计稿只画了 `Agent` 和 `文件`，但 `SidebarView` 还有 `Search`、`Commit`、`Plugin(_)`，文件视图里还有「已打开的编辑器」和「大纲」。这些不能丢。建议：

| 现有功能 | 建议的位置 |
| --- | --- |
| 全局搜索、提交、插件页 | 侧栏的**临时页面**：由快捷键、`⌘P` 或底栏「更多」菜单打开，顶部显示「‹ 返回」，回到之前的列表 |
| 提交 | 「改动」标签右上角放「提交…」，打开现有的提交页。设计稿里直接在改动标签内提交，留到以后再做：现有提交页还支持部分暂存、修改上次提交等，重写风险大 |
| 已打开的编辑器 | Agent 模式下隐藏，已有文件标签 |
| 大纲 | 保留在文件列表底部，默认收起 |
| 所有工作区总览 | 圆点最左边一个，沿用 `AgentScope::All` |
| 远端工作区、远端主机 | 和本机工作区一样是圆点；状态（未登录、连不上）写在提示里 |

## 3. 动手前要知道的六个约束

1. **卡片圆角是用纯色盖出来的。** `round_island`（`view.rs:491`）用 `frame_bg` 填四角外侧。底色换成渐变后，四角会露出色块。做法：上下两组角分别取该高度的渐变色，各调一次 `round_surface_corners`。圆角只有 9px 高，这段渐变的色差可以忽略。
2. **窗口底色和侧栏底色会提前铺好。** `view::base()`（`view.rs:75`）把 `sidebar_bg` 当作不透明面，经 `base_next_frame` 提前填充。侧栏要透出渐变，就得从 `base()` 里去掉侧栏，再画渐变。**局部重绘时也要补画渐变**，否则会留下旧像素。
3. **工作区是各自独立的 `App`。** 切换由 `switch_workspace_slot`（`winc/workspaces.rs:59`）完成，当前 `App` 拿不到相邻工作区的文件树，还没加载过的工作区要现场创建。所以横滑时不能像设计稿那样同时画出两个完整侧栏，见第 9 步。
4. **主任务现在按状态时间倒序**（`winc-agent/src/tree.rs:156`），agent 一有动静列表就会跳，和「顺序固定」冲突。
5. **`⌘\` 已有两个含义**：编辑区是 `SplitRight`，终端里是 `SplitTerminal`（`presets.rs:872`、`:886`）。agent 会话也是终端，所以焦点在会话里时，现在按下去是拆分终端。
6. **列数由卡片宽度决定。** 会话限宽必须改 `editor_terminal_area` 和 `expected_agent_terminal_size`（`app/terminal/area.rs:75`、`:96`）。只在绘制时留白的话，agent 界面的换行会错位；两处算得不一致，启动后会多触发一次 `SIGWINCH`。

渲染能力没有问题：`cpui-render` 0.4.3 已有 `fill_gradient`、`shadow`、`within`、`stroke_rounded`，不需要升级，也不需要毛玻璃。

## 4. 新增和删除

### 新增文件

| 文件 | 职责 |
| --- | --- |
| `winc-layout/src/agents/shell.rs` | 侧栏各段、圆点、卡片标签行、路径行、状态行的几何 |
| `winc-layout/src/agents/list.rs` | 把派发树压平成行：高度、缩进、折叠；纯函数 |
| `winc-theme/src/tint.rs` | 由色相算渐变两端、圆角取色、两组渐变插值 |
| `app/agents/list.rs` | 折叠状态、自动展开、定位到某个 agent |
| `app/agents/session.rs` | 会话标签的替换、并排 |
| `app/agents/swipe.rs` | 横滑手势 |
| `view/agents/shell.rs` | 渐变底、侧栏头尾、分段控件、圆点 |
| `view/agents/card.rs` | 卡片内的路径行和状态行 |

### 最后删除（第 10 步）

- `view/agents/rail.rs`、`view/agents/tree_panel.rs`
- `winc-layout/src/agents.rs` 里的 `RAIL_W`、`PANEL_*`、`TreePanelLayout`、`tree_panel()`、`rail()`，以及 `Layout::rail`、`shift_right`
- `AgentState` 的 `panel_open`、`panel_open_before_side`、`panel_width`、`panel_scroll`、`panel_content_h`、`panel_area`、`panel_resizing`、`top_bar_controls_w`
- `AgentTarget` 的 `HopNode`、`PanelToggle`、`PanelClose`、`PanelDivider`
- `ScrollTarget::AgentsTreePanel`、`Scrollbar::AgentsTreePanel`

`ToggleDispatchTree` 保留一个版本，改为「展开或收起当前任务」，避免用户自定义的快捷键失效。

### 直接复用

`next_waiting_agent`、`agents_waiting_count`、`mark_seen`、`build_groups`、`agent_owner_in`、`active_agent_changes_badge`、`open_current_changes_tab`、`draw_status_mark`、`draw_icon`、`truncate_text`、`pending_close_after_open`。

## 5. 数据和状态

### `AgentState`（每个窗口）

```rust
/// 手动折叠或展开过的任务；没有记录时按自动规则。
pub(crate) fold: HashMap<(String, u64), bool>,   // (地址, created_ms)
/// 打开临时页面之前所在的列表。
pub(crate) list_view: SidebarView,               // 只会是 Agents 或 Files
/// 两个列表各自的滚动位置：Agent 用现有 sidebar_scroll，文件用 panels.tree.scroll。
/// 会话所在的窗格；并排时才有值。
pub(crate) session_split: Option<PaneId>,
pub(crate) split_ratio: f32,
pub(crate) swipe: Option<Swipe>,
```

折叠的键带 `created_ms`，因为 `hc` 可能复用地址；现有的 `SeenMap` 也是这样做的。

### `AgentsState`（写入磁盘，`winc-config/src/state/agents.rs`）

| 字段 | 说明 |
| --- | --- |
| `sidebar_list: BTreeMap<PathBuf, 列表>` | 每个工作区停在 Agent 还是文件 |
| `tint: BTreeMap<String, u8>` | 工作区使用的色号；键用本机路径或 `hc:机器/路径` |
| `split_ratio: BTreeMap<PathBuf, f32>` | 并排比例 |
| `panel_open`、`panel_width` | 停止写入；读取时忽略，不报错 |

折叠状态不写入磁盘：agent 本身是短期的。

**工作区颜色的优先级**：项目配置里的 `window_color`（已有，存在 `status.colors`）→ `tint` 记录 → 按加入顺序从预设色里取第一个没用过的。颜色一旦分配就固定，移除其他工作区不会让它变色。

## 6. 分步实施

每一步都能单独合并，合并后软件都可用。第 1–8 步放在临时配置 `agents.workbench`（默认关）后面，第 10 步去掉这个开关。

```
1 列表数据 ─→ 2 侧栏列表 ─→ 3 侧栏外壳 ─→ 4 渐变底色 ─→ 9 横滑
                               │
                               └→ 5 单张卡片 ─→ 6 会话标签 ─→ 7 并排
8 命令面板：只依赖 3
10 收尾：全部完成后
```

### 第 1 步：列表数据（不改界面）

- `winc-agent/src/tree.rs`：`TreeOptions` 增加 `order: RootOrder { Recent, Created }`。侧栏用 `Created`，新任务在最上面；默认仍是 `Recent`，现有测试 `sorts_roots_by_status_desc_and_children_by_created_asc` 不变。
- `winc-layout/src/agents/list.rs`：`flatten(forest, facts, fold) -> Vec<Row>`。规则：

| 情况 | 行高 |
| --- | --- |
| 主任务，等待处理 / 运行中 / 完成未看 | 48，两行 |
| 主任务，空闲 / 已看过 | 32，一行 |
| 子 agent | 30，每级缩进 20，最多缩进 3 级，更深的与第 3 级对齐 |
| 已退出 | 收进「已退出 N」 |

- 自动展开：只有**子孙里有等待处理的**才展开；手动折叠优先；当前打开的 agent，其上级始终展开。
- 点击不能让列表跳动：打开一个「完成未看」的任务会把它标为已看，行高从 48 变成 32。行高变化推迟到鼠标离开列表或切换列表之后。

**验收**：`flatten` 的单元测试覆盖上表、四级嵌套、父级已删除、循环引用、手动折叠与自动展开冲突。

### 第 2 步：侧栏 Agent 列表

- `view/agents/sidebar.rs`：把「算高度」和「绘制」两遍都改为遍历 `Vec<Row>`，删掉各处手写的 `SIDEBAR_ROW_H + 1.0`。只画可见行。
- `draw_agent_row` 拆成一行和两行两种。第二行的内容：等待处理时是琥珀色的 `status.msg`；运行中是 `status.msg`，没有则用 `status.title`；收起的任务后面加「N 个子任务」。
- `AgentTarget` 增加 `ToggleFold { address, created_ms }`，点击区只有箭头，并补上 `key()`。
- 状态颜色收敛（`AgentColors::state_color`）：琥珀 = 等待处理，蓝点 = 完成未看，灰色转圈 = 运行中，其余不上色。出错归入等待处理，图标保持不同，不只靠颜色区分。
- 选中只高亮真正打开的那一行。现在子 agent 打开时高亮的是主任务（`subtree_contains`）。
- 远端分组（`include_live_shells`）现在是平铺的，这一步保持平铺。

**验收**：100 个任务滚动流畅；状态刷新时列表顺序不变；更新 `agents_sidebar_renders_waiting_banner_roots_and_exited_fold_light_and_dark`、`sidebar_scroll_clamps_before_first_paint_on_filter_or_fold`。

### 第 3 步：侧栏外壳，去掉工作区栏

侧栏宽 264，从上到下：

| 段 | 高 | 内容 |
| --- | --- | --- |
| 头 | 50 | 红绿灯、工作区名（点击弹出现有的项目菜单）、「N 个等你处理」 |
| 命令框 | 32 | 点击打开 `⌘P` |
| 分段 | 30 | `Agent n` / `文件`；临时页面时换成「‹ 返回」 |
| 列表 | 剩余 | 占满 |
| 底 | 42 | 设置、圆点、`+` |

- `app/lifecycle/window/layout.rs`：`relayout` 里的 `agents_rail_visible()` 分支改为调用 `shell::compute`，不再 `shift_right`。
- `app/lifecycle/window.rs`：`agents_rail_width`（:525）返回 0；`place_traffic_lights`（:542）恢复为 `TRAFFIC_LIGHT_LEFT`。
- **侧栏收起时**，红绿灯会压到卡片标签，标签行左侧要让出 `left_end()`。
- `app/plugins/sidebar_pages.rs`：`sidebar_tabs` 在 Agent 模式下只返回两段。
- `app/workspace/global.rs`：`set_sidebar_view` 切到临时页面时记下 `list_view`；`show_files` 在已经显示文件且焦点在文件树时切回 Agent。
- 「N 个等你处理」点击后弹出列表，逐项列出工作区、任务、等待的内容；状态栏的 `StatusItem::AgentsWaiting` 在 Agent 模式下去掉。
- `app/input/mouse/target.rs`：侧栏头部空白处可以拖动窗口；命令框、标签、圆点必须排在 `Target::TitleBar` 之前判断（:590、:790）。
- 圆点：点击走现有的 `Workspace`、`HcWorkspace`、`Machine`、`Overview`；有等待处理时变琥珀色。圆点 6px，**点击区至少 20px**。超过 8 个时，其余收进「⋯」菜单。工作区栏原有的右键菜单（移除等）要搬过来。
- 文件列表：保留现有文件树（虚拟滚动、拖放、重命名都在里面），只在顶部加「只看改动的文件 N」，打开后显示带目录的平铺列表，数据来自当前仓库的 Git 状态。

**验收**：Windows、Linux 的窗口按钮在右上角或左上角时都不重叠；全屏、收起侧栏、最窄 224px 都正常；键盘可以到达所有入口。

### 第 4 步：渐变底色

- `winc-theme/src/tint.rs`：

```
主色   = HSL(工作区色相, 0.36, 0.527)；中性色饱和度取 0
下端   = 主色的亮度 +0.25
不透明度 = 0.36（中性 0.12）× 深色 0.5 / 浅色 0.75
垫底   = 深色 36 / 浅色 246 的灰
```

  输出混合后的**不透明**颜色。这些数值参考 Ardia，自己实现，不搬它的代码。
- `cpui-render` 在线性空间里插值，网页在 sRGB 里插值，中段会略有差别。用 5 个色标按 sRGB 预先算好，结果就和设计稿一致。
- `view.rs`：`base()` 在 Agent 模式下去掉 `l.sidebar`；`base` 之后画渐变；`round_island` 按约束 1 改。
- `view/status.rs:457` 等直接用 `frame_bg` 铺底的地方，改为从同一个函数取色。
- 卡片阴影在卡片内容之前画，并用 `Frame::covered` 跳过卡片内部。圆角外侧要保留阴影，因此卡片改用 `surface_clipped` 直接画成圆角更好，但内容仍可能盖住四角。**先做成只有描边、没有阴影，再单独加阴影**（待验证）。
- 主题编辑器、用户自定义主题：自定义主题照样叠加渐变；**设置了背景图片（`has_wallpaper()`）时不画渐变**，避免盖住图片。

**验收**：浅色、深色、1x、2x、非整数缩放下四角无色块；打字、光标闪烁、终端输出引起的局部重绘不留残影；文字对比度不低于 4.5:1，6 种预设色都要量。

### 第 5 步：主区域合成一张卡片

- 卡片从上到下：标签行 42、路径行 28、内容、状态行 26。
- `relayout`：Agent 模式下 `status_height` 改为 `ISLAND_MARGIN`，状态行从卡片底部划出。
- `Layout::status` 仍指状态行，只是换位置和宽度，这样 `view/status.rs` 的命中和动画都能沿用。左右两组项目按卡片宽度重新截断。
- 路径行：会话显示「上级 / 名称 · 状态 · 用时」和更多菜单（中断、结束、查看改动）；文件显示路径。改动、预览、设置等标签不显示路径行。
- 底部终端面板放进卡片内，用细线分开；右侧面板、插件面板、Git 面板仍是独立卡片。
- 状态行要处理的现有情况：Vim 命令行临时占用（`vim_prompt_open`）、用户隐藏状态栏、状态栏里的临时消息（`flash`，`notice.rs:205`）。

**验收**：`agent_terminal_hides_status_bar_breadcrumbs` 改为检查路径行；Vim 命令行、查找条、快速打开的位置正确；模块关闭时快照逐像素不变。

### 第 6 步：会话标签固定一个

- `app/agents/open.rs`：`other_root_agent_documents` 改为 `other_agent_documents`，除目标以外的 agent 标签都关闭。先接上新的再关旧的，沿用 `pending_close_after_open`，避免闪一下空白。
- 关闭标签只断开 `hc attach`，**agent 继续运行**；确认不会走到 `ask_kill_agent`。
- 会话标签固定在最左，不能拖动、不能被拖到前面；`⌘W` 在会话上不关闭，只切到最近的文件标签。没有打开过 agent 时，该位置显示「新建 agent」。
- 顺序固定为：会话 ｜ 改动 ｜ 文件。「改动」沿用 `top_bar.rs` 里现有的虚拟标签。
- 限宽：在 `app/terminal/area.rs` 增加 `session_rect(area)`，最宽 800 并按字符宽度取整、水平居中。`editor_terminal_area`、`editor_terminal_card`（两个分支）、`expected_agent_terminal_size` **都经过它**。普通终端不限宽。
- 限宽后两侧空白处的滚轮和点击仍然交给会话。
- 恢复现场：`pending_restore` 有多个地址时，只恢复最后查看的一个。

**验收**：
- 改写 `same_root_keeps_tabs_while_switching_root_closes_other_roots`：换到子 agent 后只剩一个会话标签，普通文件标签不受影响。
- `agent_editor_terminal_size_matches_active_tab_area` 继续通过：启动尺寸等于显示尺寸。
- 在 claude-code 里输入一半后切走再切回，内容还在（待验证：依赖 `hc attach` 重放屏幕）。
- 切换耗时：若重新连接有明显停顿，改为保留最近 3 个连接、只隐藏标签。

### 第 7 步：并排

- `app/agents/session.rs`：`toggle_session_split` 取代 `toggle_agent_side_by_side`。左边会话，右边当前的代码或改动；右边没有内容时打开「改动」。
- 用 `session_split` 记住会话所在的窗格，**关闭时只撤掉这一个**。现在的 `unsplit_editor` 会把用户自己拆的窗格一起合并。
- 按键：在 `actions.rs` 的 `SplitRight`、`SplitTerminal` 入口判断，不改键位表：

| 焦点 | `⌘\` |
| --- | --- |
| agent 会话，或并排已打开 | 切换并排 |
| 代码，已有 agent 会话 | 切换并排 |
| 普通终端 | 拆分终端（不变） |
| 没有 agent 会话 | 向右拆分编辑器（不变） |

  想拆分编辑器时用 `⌘K ⌘\`、标签右键菜单或拖动标签。
- 两边在同一张卡片里，中间是细线，可拖动，双击恢复一半。每边不小于 `SPLIT_MIN`（240）；卡片太窄时按钮置灰并说明原因。

**验收**：替换 `side_by_side_toggles_split_and_restores_dispatch_panel_state`；增加「先手动拆分，再开关并排，手动的拆分还在」。

### 第 8 步：命令面板和快捷键

- `app/workspace/picker.rs`：`PickerMode::Text` 没有前缀时，结果分为 agent、文件、命令、交代任务四组。现在 `Picker::hits` 只是文件下标（`Vec<usize>`），需要新增 `PickerMode::Workbench(Vec<Row>)`，不要往原来的下标里塞其他含义。`>`、`:`、`@` 等前缀维持原样。
- 文件仍是默认首选：输入像文件名时，回车打开文件，**不能误启动 agent**。「交给 claude-code：…」始终在最后，需要主动选中。
- 交代任务：`launch_agent(&str)` 会按命令行拆分字符串，任务文字里的引号和空格会被拆坏。新增 `launch_agent_with_task(program, task)`，把任务作为一个完整参数追加；以 `-` 开头的任务前面加 `--`（待验证两个程序都支持）。远端的 `launch_on_hc_machine` 同样处理。
- 目前只对 claude-code 和 codex 提供；其他命令只启动，不带任务。
- 快捷键：

| 键 | 动作 | 说明 |
| --- | --- | --- |
| `⌥⌘J` / `Ctrl+Alt+J` | `NextWaitingAgent` | 动作已有，但没有默认键。两套预设里都没被占用；范围用 `Everywhere`，焦点在终端里也要生效 |
| `⇧⌘E` | `ShowFiles` | 已有，再按一次回到 Agent。JetBrains 预设是 `⌘1` |
| `⌘P`、`⌘B`、`⌃\`` | 不变 | JetBrains 预设保持它自己的键 |

- `next_waiting_agent` 按等待时间选，连按会在最久的两个之间来回。改为记住上次的位置，依次走完再从头开始。跳转后侧栏切到 Agent 并滚动到该行。
- 文案加到 `winc-i18n/locales/{zh-CN,en-US}`。改动作名时要同步 `winc-keymap/src/action/` 下的 `english`、`title`、`pinyin`。

**验收**：`next_waiting_agent_picks_longest_waiting` 继续通过，并增加连按三次走完三个；任务文字含引号、换行、中文、以 `-` 开头都原样传到；`pinyin_finds_commands_without_burying_english_abbreviations` 继续通过。

### 第 9 步：横滑切换工作区

- `app/agents/swipe.rs`，在 `on_wheel_event`（`app/input/mouse.rs:217`）里、滚动之前判断；复用 `note_wheel_gesture` 的新手势判定和方向锁定。
- 只在侧栏内、只对触控板、只在横向为主时启用；一次手势最多切一个，超过 70px 才切，惯性滚动不再触发。
- 文件树本身可以横向滚动（`tree.scroll_x`）：先滚树，**手势开始时已在边缘**才切换工作区。
- 画面：当前列表跟手移动并淡出，底色向相邻工作区过渡；松手后切换，新列表滑入。不同时画两个文件树（约束 3）。Agent 列表的数据来自共享的 `Hub`，以后可以补上预览。
- 切换后动画状态要交给新的 `App`，在 `switch_workspace_slot` 里和窗口一起移交。
- 首次打开的工作区要现场创建，松手后可能停顿（待验证）；超过 100ms 时，先显示名称和底色，再填内容。
- 关闭动画（`animations_on()` 为假）时直接切换。Windows、Linux 的触控板不一定有手势阶段，圆点始终可用。

**验收**：合成滚轮事件测试覆盖：未到阈值弹回、惯性不连跳、竖向滚动不误触、两端有阻尼；真实触控板手感需要人工试。

### 第 10 步：收尾

- 去掉 `agents.workbench`，删除第 4 节列出的代码。
- `rg 'agents_rail|dispatch_panel|side_by_side|PANEL_'` 应没有残留。
- 更新 README 截图和设置页文案；`winc-agents-plan.md` 顶部注明界面部分以本文为准。

## 7. 测试

每一步合并前运行（与 CI 一致）：

```sh
cargo fmt --all --check
cargo clippy -p winc-agent -p winc-layout -p winc-theme -p winc-config -p winc-keymap -p winc-app --all-targets --locked -- -D warnings
cargo test  -p winc-agent -p winc-layout -p winc-theme -p winc-config -p winc-keymap -p winc-app --locked --no-fail-fast
```

`app/snapshot/agents.rs` 里现有测试的去向：

| 测试 | 处理 |
| --- | --- |
| `agents_dispatch_tree_panel_renders_…`、`dispatch_tree_panel_hit_testing_scroll_and_hop_click` | 改为测侧栏里的树 |
| `side_by_side_shows_collapsed_dispatch_tree_button_on_right_pane` | 删除 |
| `hc_remote_machines_render_in_rail_sidebar_and_picker` | 工作区栏部分改测圆点 |
| `top_bar_agent_controls_bypass_titlebar_drag` | 扩大到侧栏头部的控件 |
| `virtual_changes_pill_triggers_tab_overflow_before_colliding` | 保留 |
| `all_workspaces_sidebar_groups_hc_workspaces_and_live_remote_shells` | 保留 |

新增快照（浅色和深色各一份）：Agent 列表、文件列表、大量数据、改动、并排、侧栏收起、远端工作区、`hc` 未安装、连接断开、没有任何 agent、没有打开目录。

`hc` 未安装或断开时，文件列表和编辑功能必须照常可用。

## 8. 主要风险

| 风险 | 影响 | 应对 |
| --- | --- | --- |
| 渐变与局部重绘配合不好 | 残影、四角色块 | 第 4 步单独合并；出问题时可以退回纯色 `frame_bg` |
| 换 agent 要重新连接 | 切换有停顿 | 第 6 步先量耗时，必要时保留最近 3 个连接 |
| 移动状态行牵涉的地方多 | Vim、提示条、插件项错位 | 只改 `Layout::status` 的位置，不重写绘制 |
| `⌘\` 含义变化 | 老用户误触 | 只在有 agent 会话时改变；首次触发时提示一次 |
| `view/workspace/top_bar.rs` 等文件持续有改动 | 合并冲突 | 新代码放新文件，原文件只加接入点；每步尽快合并 |

## 9. 需要你确认

以下是我的建议，没有异议就按它做：

1. **搜索、提交、插件页作为侧栏临时页面**（第 2 节）。备选是在底栏固定放图标，更好找，但会更挤。
2. **`⌘\` 在有 agent 会话时优先切换并排**（第 7 步）。备选是给并排另设一个键，`⌘\` 完全不变。
3. **等待处理的任务不自动置顶**，靠顶部提示和 `⌥⌘J` 找。
4. **点击子 agent 时，右边的代码不跟着变**。多个 agent 共用一个目录时，分不清改动是谁做的；等每个子 agent 有独立的 worktree 再做。

## 10. 建议的起点

先做第 1、2 步。它们不动窗口布局，风险最小，做完就能在现有界面里看到嵌套的派发树和稳定的顺序。第 4 步的渐变可以同时用一个小分支验证，它是视觉效果里唯一没有把握的部分。

## 实现记录（2026-12-24）

代码已按本计划写完，**没有编译，也没有跑过测试**。与计划不同的地方：

- 没有加临时开关：启用 Agent 模块就是新布局。
- `⌘P` 沿用原来的文件列表，只在后面加入 agent、命令和「交给 claude-code / codex」（`app/agents/work.rs`），没有新建一种面板模式；没有输入时仍只列文件。
- 「只看改动的文件」单独占一行，放在文件树上方。
- 没打开过的「改动」入口仍排在全部标签之后，还没有挪到会话标签旁边。
- 点侧栏头部的工作区名打开全部工作区的菜单；项目菜单在文件列表的标题行。
