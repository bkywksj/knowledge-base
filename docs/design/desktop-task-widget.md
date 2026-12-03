# 待办桌面便签（Desktop Task Widget）设计

> 状态：P1 已实现并通过桌面端自动化验收（Windows，调试版 + 便携模式临时数据）· 2026-12-03
> 原型：https://claude.ai/artifact/HGBLdRwL7dqrBkQqsChzQD（4 张：桌面效果 / 单张结构 / 菜单 / 入口）

## 0. 实现现状（P1）

| 部分 | 位置 |
|------|------|
| 配置 + 建窗 / 层级 / 恢复 / 屏幕外纠偏 | `src-tauri/src/services/task_widget.rs`（含单测） |
| Command | `src-tauri/src/commands/task_widget.rs`（`task_widget_*`，仅桌面端） |
| 权限 | `src-tauri/capabilities/task-widget.json`（`task-widget-*`） |
| 待办变更广播 | `commands/tasks.rs` 的 `notify_changed`：所有写操作成功后发 `tasks:changed { source }` |
| 便签页面 | `src/pages/task-widget/index.tsx`，路由 `#/task-widget/:id` |
| 纯逻辑（配色 / 到期文字 / 快速添加条件） | `src/lib/taskWidget.ts`（含单测） |
| 入口 | 待办页顶栏 `PinToDesktopButton`；托盘「显示 / 收起桌面便签」 |
| 主窗口联动 | `App.tsx` 监听 `tasks:changed`（跳过 source=main）；`AppLayout.tsx` 监听 `task-widget:navigate` |

和下文设计不同的地方：
- **配置存 `{data_dir}/task-widgets.json`，没建表**（见 3.2）
- **开了「应用启动锁」时不自动恢复便签**：便签不走锁屏门禁，启动即恢复等于没解锁就把待办摆在桌面上
- 设置做成盖在列表上的面板，不用下拉菜单：便签窗口很小，下拉 / 二级菜单会被窗口边界裁掉
- 标题栏按下即拖动（`startDragging`），没用 `data-tauri-drag-region`：那个双击会最大化

### 验收记录（2026-12-03）

用调试版的 WebView2 调试口驱动真实窗口，层级用 Win32 `EnumWindows` 读实际 Z 序和 `WS_EX_TOPMOST` 核对：

| 项 | 结果 |
|----|------|
| 待办页「贴到桌面」建便签；「今天」只列今天 + 逾期，明天 / 无日期 / 其它分类不混入 | 通过 |
| 便签勾选 → 库 + 主窗口待办页计数实时变；主窗口改 → 便签 1.5s 内跟上 | 通过 |
| 循环任务勾选 = 完成本次（顺延到下一次，不整条结束） | 通过 |
| 快速添加带视图条件（今天到期 / 归分类） | 通过 |
| 设置面板：视图 / 分类下拉（不被窗口裁掉）/ 颜色 / 层级写入配置 | 通过 |
| 「详情 ›」→ 主窗口跳待办页并打开那条 | 通过 |
| 同一列表复用；✕ 后配置保留、再贴复用；分类视图缺分类被拒 | 通过 |
| 托盘「显示 / 收起」（toggle_all） | 通过 |
| 重启自动恢复（视图 / 颜色不丢）；开启动锁时不恢复、解锁后可手动打开 | 通过 |
| 层级 置顶 / 普通 / 贴桌面 任意切换两轮，每步实际 Z 序符合预期 | 通过（修复后） |

验收中发现并修掉的问题：
- **贴桌面 → 置顶时好时坏**：tao 的两个开关都是异步 `SetWindowPos`，挨着发顺序不稳。改为先清两个标志、隔 250ms 再设目标（`apply_layer`）
- **贴桌面 → 普通后窗口仍压在最底层**：`set_focus` 被 Windows 的前台锁拦住，改为「置顶再取消置顶」提到普通窗口最前
- 行内小图标（循环 / 重要）被全局 `svg{display:block}` 挤到独立一行；输入框带主题白底；设置面板「完成」在默认高度下被裁掉

仍需人工确认（自动化做不了）：用鼠标拖标题栏移动、拖边缘改大小、拖完后重启位置是否记住；Win+D 下贴桌面便签的表现。

P1 没做、留给 P2：折叠、透明度、字号、锁定位置、右键菜单、行内展开子任务（现在只显示「子任务 a/b」）、「未来 7 天」和「项目」视图、全局快捷键、设置页开关。

## 1. 要解决什么

用户希望待办像 Windows 便签那样「贴」在桌面上：不用打开主窗口，抬眼就能看到今天要做什么，顺手勾掉、顺手加一条。

现状：只有「快速记一笔」悬浮窗（`#/quick-add`，只能往日记里追加）、定时推送弹窗和紧急提醒窗，没有常驻显示待办的窗口。

## 2. 功能范围

### 2.1 便签 = 一个筛选条件

每张便签显示一个列表，可同时开多张（参考截图里的多张便签并排）：

| 视图 | 内容 | 快速添加时自动带上 |
|------|------|------|
| 今天（默认） | 今天到期 + 已逾期，未完成 | due_date = 今天 |
| 未来 7 天 | 7 天内到期 | due_date = 今天 |
| 重要 | important = 1 | important = 1 |
| 全部未完成 | status = 0 | — |
| 分类 X | category_id = X | category_id = X |
| 项目 X | project_id = X | project_id = X |

只显示主任务；子任务在行内展开（见 2.3）。已放弃（status = 2）的不显示。

### 2.2 窗口

- 无边框、圆角阴影、不进任务栏（`decorations(false)` + `skip_taskbar(true)` + `shadow(true)`），和 `quick-add` 同一套做法
- 拖标题栏移动（`startDragging`），右下角拖动改大小，最小 220×120
- 双击标题栏折叠成一条，再双击展开
- 层级三选一：**置顶**（`always_on_top`）/ **普通** / **贴桌面**（`always_on_bottom`，默认）
- 6 种纸张色 + 透明度（40%–100%）+ 字号（小 / 中 / 大）
- 锁定位置和大小（防误拖）
- ✕ 只关窗口，配置保留在列表里（`visible = false`），不删任何待办

### 2.3 便签里能做的事

- 勾选完成 / 取消完成；循环任务沿用现有逻辑生成下一次
- 到期显示：逾期红、今天橙、其它灰；有提醒显示铃铛；右侧圆点表示优先级
- 点行展开子任务，可直接勾选子任务
- 悬停出现「详情 ›」→ 唤起主窗口并打开该任务详情
- 右键：完成、推迟到明天、设为重要、删除（删除要二次确认）
- 底部输入框回车添加，自动带上视图条件（表 2.1 第三列）；可选复用现有的 AI 时间识别
- 已完成区默认折叠，只显示数量；当天完成的留到 0 点后消失

**刻意不做**：在便签里编辑描述 / 附件 / 循环规则 / 提醒时间。这些点「详情」到主窗口处理，便签保持轻量。

### 2.4 入口

1. 待办页工具栏「贴到桌面」→ 弹出选择：当前筛选 / 重要 / 选分类或项目 + 颜色。同一个视图已经贴过就把那张调到前面，不重复创建
2. 托盘菜单「桌面便签 ›」：显示 / 隐藏全部、新建「今天」便签
3. 便签自己的「⋯ → 新建一张便签」
4. 全局快捷键 `global.toggleTaskWidgets`：显示 / 隐藏全部，默认 `CommandOrControl+Alt+T`（现有 5 个全局键没有占用；Linux 下常被终端占用，允许用户改）
5. 设置 › 桌面便签：「启动知识库时恢复桌面便签」（默认开）+ 快捷键

## 3. 技术方案

### 3.1 窗口（Rust）

在 `services/popout_window.rs` 增加 `open_task_widget(app, widget_id)`，`services/` 里新增 `task_widget.rs` 管配置：

- label：`task-widget-{id}`；URL：`index.html#/task-widget/{id}`
- 同一个 id 已存在就 `show + set_focus`（和 `open_note` 一致）
- 先 `visible(false)` 建窗，前端首帧画好后自己 `show()`，避免白屏闪一下（照搬 quick-add）
- 位置 / 大小：前端监听 `onMoved` / `onResized`，防抖 500ms 后调 `task_widget_save_bounds` 写回
- 恢复时检查坐标是否落在当前任一显示器内，不在就挪回主屏（换显示器 / 拔掉副屏后防止窗口跑到屏幕外）
- 应用启动：`setup` 里读配置，`visible = true` 的逐个打开（受设置开关控制）

新 capability 文件 `capabilities/task-widget.json`，`windows: ["task-widget-*"]`，权限参照 `push-popup.json`，另加 `allow-set-always-on-bottom`、`allow-start-resize-dragging`、`allow-set-position`。

**仅桌面端**：移动端不注册入口（安卓桌面小组件是另一件事，见第 5 节）。

### 3.2 配置存哪

便签布局是**本机**的事（不同电脑的屏幕不一样），**不参与多端同步**。

**实际采用：`{data_dir}/task-widgets.json`**（开发版 `task-widgets-dev.json`），Rust 侧加锁读-改-写、临时文件 + rename 落盘。
字段：`id, view, categoryId, color, layer, x, y, width, height, visible, showDone`。

没走原先推荐的新表，原因：
- 建表要升 schema，旧版应用 / MCP 打开新库会报「库比应用新」拒绝打开，为几行布局配置不值得
- 便签最多 8 张、只有本机读写，JSON 足够；拖动后防抖 600ms 才写一次
- 放 data_dir 而不是 app_config_dir：多开实例各有各的数据目录，配置天然分开

坐标落在屏幕外（换显示器、拔掉副屏）时，靠 3.1 的「挪回主屏」兜底。

### 3.3 数据刷新（关键）

Zustand store 每个 webview 各一份，便签窗口和主窗口互相看不到对方的状态，只能靠事件。

现在只有紧急提醒窗在改完任务后 `emit("tasks:list-refresh")`，主窗口监听（`App.tsx`）。便签需要的是**反过来也能收到**，所以：

1. **Rust 侧统一广播**：所有修改任务的 Command（增 / 改 / 完成 / 删除 / 排序 / 子任务）成功后 `app.emit("tasks:changed", {ids})`。放在 Rust 侧而不是前端各处 emit，是为了 AI 规划、同步拉取这些不经过前端的写入也能通知到
2. 主窗口把现有 `tasks:list-refresh` 监听改成同时监听 `tasks:changed`（旧事件保留兼容）
3. 便签窗口监听 `tasks:changed` → 防抖 300ms 重新拉自己的列表
4. 兜底：便签获得焦点时、每分钟、跨 0 点时各重拉一次（逾期 / 今天的判断随时间变化；kb-core / MCP 直接写库不会发事件）

### 3.4 前端

- 新路由 `#/task-widget/:id` → `src/pages/task-widget/index.tsx`，不套 `AppLayout`（参考 `quick-add` / `push-popup` 页）
- 列表查询复用 `taskApi` 现有的筛选接口，不新写 SQL；若缺少「今天 + 逾期」组合筛选，在 Service 层补一个
- 调用统一封装到 `src/lib/api/` 的 `taskWidgetApi`
- 行组件可从 `TaskCard` 抽一个紧凑版，不直接复用（字号、间距差别大）

### 3.5 风险与待验证

| 项 | 说明 |
|----|------|
| 贴桌面 + Win+D | 「显示桌面」很可能把 always_on_bottom 的窗口也藏起来。开发前先在 Windows 10 / 11 真机验证；如果会被藏，第一版接受并在设置里说明 |
| 透明度 | 窗口透明需要 `transparent(true)`，WebView2 下要配合 CSS 背景透明；先在 Windows 验证，macOS 需要 `macOSPrivateApi` |
| 多实例 | 配置存在各实例自己的库里，天然各管各的；需确认多开时两个实例的便签标题能区分（标题栏加实例名） |
| 内存 | 每张便签是一个 WebView（约 30–60MB）。设上限 8 张，超出提示 |
| 数据库锁定（加密库未解锁） | 便签显示「需要先在主窗口解锁」+ 打开主窗口按钮 |

## 4. 分期

- **P1（MVP）**：今天 / 重要 / 全部未完成 / 分类四种视图；勾选、快速添加、详情跳转；颜色、置顶 / 普通 / 贴桌面；位置大小记忆、启动恢复；`tasks:changed` 广播；待办页和托盘入口
- **P2**：项目 / 未来 7 天视图；子任务展开；右键菜单；折叠、透明度、字号、锁定；全局快捷键；设置页
- **P3**：安卓桌面小组件（原生 AppWidget，不是 WebView，单独评估）

## 5. 不在本次范围

- 安卓 / iOS 桌面小组件
- 便签里写自由文本（纯便签功能）—— 这是「待办便签」，内容只来自待办
- 便签布局多端同步
