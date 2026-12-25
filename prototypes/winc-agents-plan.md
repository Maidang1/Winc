# 代码实现计划：winc 接入 `hc` 的 agent 看板

- 设计稿：同目录的 `winc-agents.html`
- 基线：winc 0.3.1030（835384ece），herdr-core（命令 `hc`）0.1.23
- 路径省略 `crates/` 前缀；`app/`、`view/` 指 `winc-app/src/` 下的目录
- 标「待验证」的是推断，其余已对照源码或 `hc` 接口文档核实

## 1. 总体结构

```
hc 后台服务 ⇄ hc connect（子进程）
                 │ 读线程解析出 Event，经 UserEvent::Agents 唤醒界面线程
        winc-agent：Client + Registry
                 │ 由 Shared.agents（Hub）持有，整个进程一份
     ┌───────────┼───────────┬───────────┐
   看板标签     派发树面板    所有工作区     状态栏
     └── 点节点 → 编辑区终端标签，运行 hc attach <id>
```

三条原则：

1. **数据只有一份。** 视图每次从 `Registry` 取数据，不各自保存 agent 状态。
2. **终端内容不经过看板。** 看板只用状态事件，画面由 `hc attach` 提供。
3. **新代码放新文件。** 原有文件只加接入点，见第 9 节。

### 新增文件

| 文件 | 职责 |
| --- | --- |
| `winc-agent/src/protocol.rs` | 请求编码、消息解码 |
| `winc-agent/src/client.rs` | `hc connect` 子进程、读写线程、重连 |
| `winc-agent/src/registry.rs` | 终端记录，应用快照和事件 |
| `winc-agent/src/tree.rs` | 过滤、建树、收起规则、计数 |
| `winc-agent/src/describe.rs` | 种类、名字、任务、状态的取值 |
| `winc-layout/src/agents.rs` | 树的节点位置和连线、派发树面板、工作区栏的几何 |
| `app/agents.rs` | 模块开关、视图状态、工作区归属 |
| `app/agents/hub.rs` | 连接的生命周期、向窗口分发 |
| `app/agents/open.rs` | 打开、切换、启动 agent |
| `app/agents/input.rs` | 点击、滚动、键盘 |
| `app/agents/changes.rs` | 改动行数、打开差异 |
| `view/agents/{board,tree_panel,overview,rail,node}.rs` | 绘制 |

`winc-agent` 只依赖 `winc-config`（使用已公开的 `Json`），不依赖界面，可以单独测试。不引入 serde 或 tokio。

## 2. 数据模型（`winc-agent`）

```rust
pub struct Terminal {
    pub address: String,            // "t7"
    pub parent: Option<String>,     // 创建后不变
    pub name: Option<String>,
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub foreground: Option<Foreground>, // name, argv, cwd
    pub title: String,
    pub reported: bool,             // 是否上报过状态
    pub status: Option<Status>,     // app, state, kind, title, msg
    pub status_ms: Option<u64>,
    pub created_ms: u64,
    pub live: bool,
    pub exit_code: Option<i32>,
    pub turn: u64,
}

pub enum State { Working, Done, Blocked(Option<Kind>), Error, Idle, Unreported, Unknown, Exited }

pub struct Node { pub address: String, pub depth: u16, pub children: Vec<usize>, pub ghost: bool }
pub struct Forest { pub nodes: Vec<Node>, pub roots: Vec<usize> }
```

`Kind` 为 `permission`、`question`、`auth`。解码时忽略不认识的字段，`state` 不认识时记为 `Unknown`。

### 2.1 事件的应用

连接后依次发送 `hello`、`events.subscribe`，用返回的快照整体替换 `Registry`，再逐条应用：

| 事件 | 处理 |
| --- | --- |
| `created`、`restarted` | 加入或整条替换 |
| `finished` | 标记结束，记下退出码，清除前台程序 |
| `removed` | 删除 |
| `lost` | 仍算存活，清除前台程序 |
| `status`、`title`、`turn`、`foreground` | 替换对应字段 |
| `missed` | 用附带的完整列表替换 |
| `labels`、`size`、`keep` 和不认识的 | 忽略 |

`Registry::apply` 返回看板内容是否变化，没变化不重绘。标题变化很频繁，只有影响显示文字时才算变化。

### 2.2 连接（`client.rs`）

- 启动参数为 `hc connect`，读线程按行解析并放入队列，再唤醒界面线程。唤醒合并：队列已有未取的事件时不重复发送。
- `hc` 的路径用登录 shell 的环境查找（`winc_editor::shell::Shell`）。从程序坞启动的应用拿不到终端里的 `PATH`，直接查找会找不到。
- 45 秒没有任何消息（心跳约 15 秒一次）视为断线，按 1、2、4…30 秒重连。
- 每个请求带编号，10 秒没有应答就返回错误。
- 连接状态：`Off`、`Missing`（没有安装）、`Connecting`、`Ready`、`Lost { since }`、`Incompatible`（缺少所需方法）。
- `Lost` 时保留原有数据，界面标注已断开，不把 agent 显示成已结束。

### 2.3 过滤和建树（`tree.rs`）

满足任一条就显示：`reported` 为真；前台程序是已知 agent；有 `parent`；是别的终端的 `parent`。

- 地址含 `/` 的是其他机器上的终端，第一版忽略。
- `parent` 指向不存在的记录时，节点提升为根，并标记「上级已删除」。
- 父级已结束但仍有要显示的子孙时，设 `ghost`，画成灰色虚线。
- 建树时记录访问过的地址，数据异常出现循环时断开，避免死循环。
- 根按最近状态时间倒序；同一父级下按创建时间正序，避免节点来回跳动。

**看过就收起**：保存 `(地址, 创建时间) → 看过时的 turn`。节点状态为 `Done` 或 `Exited`、`turn` 没有增加、且没有要显示的子孙时收起。再次开始工作会使 `turn` 或状态变化，节点自动回来。加入创建时间，是为了防止服务重置后地址重复。

### 2.4 显示内容（`describe.rs`）

| 内容 | 依次取第一个有值的 |
| --- | --- |
| 种类 | `status.app` → 前台程序名 → `argv[0]` |
| 名字 | `name` → 种类加地址 |
| 任务 | 启动参数中的任务 → `status.title` → `title` → `status.msg` → 命令行 |
| 用时 | `status_ms` 至今，没有时用 `created_ms` |

「启动参数中的任务」按种类识别：claude、codex 取第一个不属于选项的位置参数。无法确定时跳过，不猜。前台程序可能是 `node`，这时再检查它的 `argv`。

## 3. 接入应用（`app/agents.rs`、`hub.rs`）

参照语言服务器 `app/lsp/hub.rs` 的共享方式：

- `Shared` 增加 `agents: Rc<RefCell<agents::Hub>>`。
- `UserEvent` 增加 `Agents`，在 `winc.rs` 中与 `UserEvent::Lsp` 并列处理：取出事件，再请求正在显示看板、派发树、总览的窗口重绘。
- 第一个启用模块的窗口画完首帧后建立连接；最后一个窗口关闭或模块关闭时结束子进程。`hc` 的后台服务和 agent 不受影响。
- 用时文字每分钟变化，用定时唤醒刷新；看板不可见时不唤醒。

### 模块开关

按现有 `debug_enabled` 的写法添加 `agents_enabled`，需要改动：

`winc-config/src/config.rs`、`config/fields/`；`winc-layout/src/settings.rs`、`settings/{controls,descriptions,names,pages}.rs`；`winc-keymap/src/action/group.rs` 的 `Module`；`app/settings/{switches,adopt}.rs`、`app/settings.rs`；`app/lifecycle/command_menus.rs`；`app/workspace/session.rs`、`view/workspace/start.rs`；`winc-i18n/locales/` 两种语言。

依赖终端模块，规则与 `debug_enabled()` 相同：终端模块关闭时视为关闭。

## 4. 看板标签

### 4.1 文档类型

看板是编辑区的一种特殊标签。`Document` 增加 `agents: bool` 和 `Document::agents(id, title)`，写法与 `Document::terminal` 相同。

代码里约 50 处判断 `doc.terminal`，多数是在排除「不是文件的标签」。增加方法：

```rust
/// 不对应文件、由界面层绘制的标签：终端和看板。
pub fn is_surface(&self) -> bool { self.terminal || self.agents }
```

逐处判断：排除文件操作的改用 `is_surface()`；真正针对终端的保持不变。重点是 `closing.rs`、`backup.rs`、`recent.rs`、`tab_drag.rs`、`tab_windows.rs`、`files.rs`、`search_dialog.rs`，漏改可能把看板当成未保存文件。

- 每个窗口只有一个看板，再次打开时切过去。可以关闭，用命令 `ShowAgents` 重新打开。
- 第一版不允许拖到别的窗口。

### 4.2 布局和绘制

`winc-layout/src/agents.rs` 是纯函数：

```rust
pub fn board(area: Rect, forest: &Forest, scroll: (f32, f32)) -> BoardLayout;
pub struct BoardLayout { pub nodes: Vec<(usize, Rect)>, pub links: Vec<Link>, pub content: (f32, f32) }
```

- 从左到右展开：叶子依次向下排，父节点对齐第一个子节点。
- 节点大小固定，不随文字变化，状态更新时不重新排版。
- 只绘制可见的节点和连线。
- 颜色复用主题现有的强调、警告和错误色；节点底色和连线由现有背景色与文字色混合得出，自定义主题无需改动。
- agent 图标用 `include_bytes!` 内置 SVG，经 `winc_preview::svg` 渲染后按大小和缩放倍数缓存。没有内置图标的用终端图标。

在 `view.rs` 的 `draw_editor` 中，与 `doc.terminal` 并列增加一个分支。

### 4.3 交互

- `Hits` 增加 `agents: Vec<(Rect, AgentTarget)>`，绘制时登记；`Hover` 和 `Target` 各加一个 `Agent(AgentTarget)`。
- `AgentTarget`：`Node`、`Changes`、`Filter`、`Launch`、`ShowSeen`、`PanelToggle`、`Workspace`、`Overview`。
- **目标保存终端地址，不保存序号。** 从按下到松开之间树可能变化，用序号会打开错误的终端。
- 键盘：方向键在父子和同级间移动，回车打开，`/` 筛选。
- 右键菜单：打开、查看改动、复制地址、中断、结束。结束前必须确认，并注明会一起结束的子 agent 数量。

### 4.4 空态

| 条件 | 显示 |
| --- | --- |
| `Missing` | 安装方法和「重新检查」 |
| `Incompatible` | 当前版本和需要更新的提示 |
| 没有打开目录 | winc 现有的开始页 |
| 没有 agent | 派发树示意和「启动 claude / codex」 |
| 全部看过 | 「这里的结果你都看过了」和「展开已看过的 N 个」 |

## 5. 打开终端

### 5.1 启动方式

现在新终端的程序来自 `want_shells` 里的一条命令文字，经 `launch()` 分词。直接拼 `hc attach t7` 能运行，但会带上 shell 集成、输出保存和会话恢复，因此单独处理：

- 新增 `want_attach: Vec<Option<String>>`，与 `want_shells` 等并行数组一起维护。必须同步的位置：`app/terminal.rs` 的新建和清空、`terminal/area.rs` 的新建、`terminal/groups.rs` 的删除、`terminal/helper.rs` 的取出和重建、`terminal/session.rs` 的恢复。漏掉一处，数组错位就会接错终端。
- 新增 `App::open_agent(address)`，仿照 `new_editor_terminal`，只是多填 `want_attach`。
- 在 `helper.rs` 发送 `ToHelper::Spawn` 时，若有 `want_attach`：

| 字段 | 值 |
| --- | --- |
| `program`、`args` | `hc` 的完整路径；`attach`、地址 |
| `login` | 否 |
| `integration` | 无 |
| `replay`、`record` | 无，历史由 `hc` 保存 |
| `scrollback` | 不变 |

- 环境变量去掉 `HC_TERMINAL_ID`，避免被当成在另一个终端里运行（待验证是否影响 `attach`）。
- `TermTab` 增加 `agent: Option<String>`，后面的规则都依据它判断。

`winc-pty` 不需要改动。

### 5.2 与普通终端不同的地方

| 场景 | 处理 |
| --- | --- |
| 关闭标签、退出应用 | `TermTab::busy()` 对 agent 返回 `None`，不询问；进程结束只是断开连接 |
| 再次打开同一个 agent | 找到 `agent` 相同的标签并切过去 |
| 从派发树切换 | 目标没有标签时，在当前标签位置打开，再关闭原标签 |
| `attach` 自己退出 | agent 已结束则显示最后画面和「已结束」；仍存活则提供「重新连接」 |
| 恢复会话 | 只保存地址；启动后等 `Registry` 就绪，存在才连接，否则不恢复该标签 |
| 标签标题和状态 | 取自 `Registry`，不用终端标题 |
| 打开已结束的 agent | 用 `terminal.read` 读取最后输出，只读显示 |

按键冲突：`hc attach` 用 `Ctrl+\` 断开。断开后标签显示「重新连接」，不自动关闭。

### 5.3 启动新 agent

通过 `terminal.run`，参数为 `argv`、`cwd`、`size`（`cols`、`rows`），并设 `no_parent: true`。编辑器可能是从 `hc` 终端里启动的，不设会连到错误的父级。返回地址后直接调用 `open_agent`，不等 `created` 事件。

可启动的程序：在登录 shell 的 `PATH` 中找到的 claude、codex 等，加上设置里自定义的命令。

### 5.4 派发树面板

- 位于 agent 终端右侧，属于编辑区内部：在 `draw_editor_terminal` 前把 `layout.editor` 切出右侧一列。终端行列数按剩余宽度计算，会触发一次改变大小。
- 数据为当前 agent 所在的整棵树，包括已看过的，当前项高亮。
- 默认宽 280，可拖动；编辑区宽度小于 720 时自动收起；是否展开和宽度按工作区保存。
- 展开和收起不逐帧改变终端大小，只在动画结束时改一次，避免 TUI 反复重画。
- 普通程序不显示面板。

## 6. 工作区归属和总览

### 6.1 归属

```rust
pub fn owner(terminal: &Terminal, roots: &[Root]) -> Option<WorkspaceId>
```

1. 沿 `parent` 找到根，用根的目录判断；子 agent 跟随根。
2. 目录取前台程序的 `cwd`，没有时取启动时的 `cwd`。
3. 匹配最深的工作区目录；比较前先规范化路径。
4. 不匹配时，查它是不是某个工作区仓库的工作树（现有的 `Git::common_dir`），在后台查询并按目录缓存。
5. 仍不匹配的归入「其他目录」。

前台目录会随 `cd` 变化。为避免节点在工作区之间跳动，归属确定后保持不变，除非该工作区被移除。

### 6.2 工作区列表

状态文件增加 `workspaces: Vec<PathBuf>`，保存工作区栏的顺序。打开目录时加入，右键可移除；移除不影响 agent。

### 6.3 总览和工作区栏

- 工作区栏固定在窗口最左侧。`Layout::compute` 不改签名：先按减去栏宽后的宽度计算，再把结果整体右移。红绿灯位于栏顶部，`left_end` 相应调整。
- 总览是窗口级状态 `App.agents.overview: bool`。为真时不画侧栏和编辑区，命中测试也走单独分支，防止点到下面的内容。
- 总览复用看板的布局函数，每个工作区一行。
- 状态栏显示「N 个等你处理」，点击跳到等待最久的一个。

### 6.4 第一版切换：多窗口

`Request` 增加 `OpenAgent { root, address }`：用 `Shared::window_with(root)` 查找窗口，有则切过去并调用 `open_agent`；没有则用 `new_window` 打开，等终端就绪后执行。

第 8 节完成后，只替换这个请求的处理，界面代码不变。

## 7. 查看 AI 改动

- **行数**：在后台对 agent 所在工作树执行 `git diff --numstat HEAD`，复用 `winc-editor/src/git/parse.rs` 的 `parse_numstat`，另加未跟踪文件数。
- **刷新时机**：看板可见时，在 `turn` 变化或状态改变后刷新；同一工作树最短间隔 2 秒，同时最多运行 2 个。
- **归属**：一个工作树只有一个 agent 时显示在节点上；多个 agent 共用时，显示在工作区标题上并注明「共用目录」。
- **已提交的改动**：agent 自己提交后，与 `HEAD` 比较会变成 0。独立工作树改为与主分支的合并基点比较，并注明「含已提交」。
- **打开差异**：agent 的工作树就是当前目录时，切到「提交」视图。否则在差异标签中打开那个工作树的改动，不切换当前目录。现有的 `open_worktree` 会切换整个窗口的目录，不能直接用。
- **编辑**：点差异中的某一行，用现有的打开文件功能打开该工作树中的文件。

## 8. 同一窗口多个工作区

### 8.1 做法

每个工作区保留完整的 `App`，窗口只有一个「当前」工作区：

```rust
struct Slot { key: WindowKey, app: App, place: Place, /* 原有字段 */ }
enum Place { Shown, Parked { host: WindowKey } }
```

- 从 `App` 中拆出 `WindowShell`：系统窗口、渲染器、输入法、红绿灯、辅助功能等只能有一份的对象。切换时把它从一个 `App` 移到另一个。
- 每个 `App` 仍有自己的 `WindowKey`，后台任务的结果照旧按编号送达，停放时也能收到。
- winit 的窗口事件只送给 `Shown` 的那个。

切换顺序：提交输入法 → 结束拖动和菜单 → 移交外壳 → 更新大小、缩放和主题 → 补一次文件和 Git 刷新 → 重绘。

### 8.2 停放状态

`window.handle` 为 `None` 现在表示测试环境，共 45 处判断，其中一些会跳过确认框直接执行。停放后句柄同样是 `None`，所以要分开：

```rust
pub enum Presence { Shown, Parked, Headless }  // Headless 只用于测试
```

逐处替换，按三类处理：

| 类别 | 停放时 |
| --- | --- |
| 弹确认框 | 不执行，排队等切回来再问；工作区栏显示提示点 |
| 绘制、光标、滚动 | 跳过 |
| 后台任务 | 照常 |

集中在 `app/git/`、`app/settings*`、`app/terminal*`、`app/workspace/session.rs`、`folders.rs`、`global/replace.rs`。替换完成后不再允许直接判断 `handle.is_none()`。

### 8.3 停放时的资源

| 资源 | 处理 |
| --- | --- |
| 标签、撤销历史、未保存内容、终端 | 保留 |
| 自动备份 | 继续，保证崩溃后可恢复 |
| 文件监视、Git 定时刷新 | 暂停，切回时补一次 |
| 语言服务器 | 视为空闲，由现有的 5 分钟规则关闭 |
| 图片、字形缓存 | 释放 |

### 8.4 退出和恢复

- 关闭窗口或退出时，依次检查全部工作区；有未保存内容的先切过去再询问，取消任何一个就停止退出。`ask_on_quit` 也要计入停放的工作区。
- 恢复时只加载当前工作区，其余在首次切换时加载，不影响启动时间。

## 9. 对现有文件的改动

| 文件 | 改动 |
| --- | --- |
| `winc.rs` | `Shared.agents`、`Request::OpenAgent`、事件分支；第 8 节改 `Slot` |
| `app.rs` | `App.agents` 字段、`UserEvent::Agents` |
| `app/hover.rs`、`app/hits.rs`、`app/input/mouse/target.rs`、`click.rs` | 各加一个分支，转到 `app/agents/input.rs` |
| `view.rs` | 看板、派发树、总览、工作区栏的绘制入口 |
| `winc-editor/src/document.rs` | `agents` 字段、`is_surface()` |
| `app/terminal.rs`、`terminal/{area,groups,helper,session,tab}.rs` | `want_attach`、`TermTab.agent` |
| `app/lifecycle/{closing,backup}.rs`、`winc/quit.rs` | 特殊标签、停放工作区的退出检查 |
| `winc-config/src/state.rs` | 工作区列表、已看过记录、面板宽度 |
| `winc-keymap/src/action*` | `ShowAgents`、`ShowAllWorkspaces`、`NextWaitingAgent`、`NewAgent`、`ToggleDispatchTree` |

## 10. 实现顺序

每一步是一个可以单独合并的 PR，合并后程序保持可用。

| # | 内容 | 依赖 | 完成标准 |
| --- | --- | --- | --- |
| 1 | `protocol`、`registry` | — | 回放录制的消息，结果与 `hc ls` 一致 |
| 2 | `tree`、`describe` | 1 | 过滤、灰色父节点、循环、收起的测试通过 |
| 3 | `client` 和重连 | 1 | 结束 `hc connect` 后自动恢复，数据正确 |
| 4 | 模块开关、`Hub`、事件分发 | 3 | 关闭时没有 `hc` 进程；开启不推迟首帧 |
| 5 | `want_attach`、`open_agent`、关闭规则 | 4 | 用命令打开指定 agent；关闭标签后 agent 仍在运行 |
| 6 | 看板标签和 `is_surface()` | 2、4 | 只读显示，不会触发保存或备份 |
| 7 | 看板交互、筛选、收起、空态 | 5、6 | 点节点进入正确的终端，光标就位 |
| 8 | 启动 agent | 7 | 空白工作区启动 claude，派发的子 agent 自动连线 |
| 9 | 派发树面板 | 7 | 切换不增加标签；开合只改变一次终端大小 |
| 10 | 归属、总览、工作区栏、多窗口切换 | 7 | 10 个工作区、18 个 agent 一屏显示；点一次到达终端 |
| 11 | 会话恢复、已看过记录 | 7 | 重启后标签重新连接，已删除的不恢复 |
| 12 | 改动行数和差异 | 10 | 行数与 `git diff` 一致；查看时不切换目录 |
| 13 | `Presence` 替换 45 处判断 | — | 行为不变，现有测试全部通过 |
| 14 | 拆出 `WindowShell` | 13 | 行为不变 |
| 15 | 停放、切换、退出、恢复 | 10、14 | 第 11 节的安全测试通过 |

- **第 7 步后**：能看到派发出去的 agent 并一键进入终端。
- **第 12 步后**：除「同一窗口切换」外，设计稿全部可用。
- 第 13、14 步是纯重构，单独合并，不夹带功能。

**第 5 步开始前先手动试一次**：在 winc 终端里运行 `hc attach`，检查中文输入法、粘贴、鼠标、改变大小和状态标记。若有问题，改为由 `winc-agent` 通过 `terminal.attach` 接收数据流，再送入终端模拟器；工作量会明显增加，所以要尽早确认。

## 11. 测试

只覆盖会造成实际损失的错误：

| 风险 | 测试 |
| --- | --- |
| 接错终端 | 按下后树发生变化，仍打开原来的地址；`want_*` 数组增删后长度一致 |
| 状态错误 | 录制的消息逐条回放；`missed` 后与快照一致；未知字段和状态不报错 |
| 树错误 | 父级缺失、循环、父级已结束、收起后重新工作 |
| 误杀 agent | 关闭标签、窗口、退出应用，都不发送 `terminal.kill` |
| 丢失内容 | 停放的工作区有未保存内容时，退出必须询问；取消后全部保留 |
| 跳过确认 | 停放时触发丢弃改动、删除工作树，操作不执行 |

客户端测试用一个假的 `hc` 程序，按脚本输出消息，不依赖本机的真实服务。界面沿用现有的 `app/snapshot/` 截图测试，覆盖看板、派发树、总览和各种空态的明暗两套主题。

## 12. 需要在实现中确认

| 问题 | 影响的步骤 | 备选 |
| --- | --- | --- |
| `hc attach` 在 winc 终端里是否完整可用 | 5 | 直接接收数据流 |
| 同一个 agent 在两处打开、大小不同时的表现 | 5、9 | 后打开的一方只读（`--observe`） |
| claude、codex 实际上报哪些字段 | 2 | 按 2.4 的顺序回退 |
| macOS 上移交系统窗口是否闪烁、输入法是否正常 | 14 | 保留多窗口切换 |
| 每个停放工作区占用多少内存 | 15 | 长时间不用的只保存现场 |
