# Mac 实机验证

适用于 Tauri 和 Qt 项目：确认 Windows 上的功能在 Mac 上表现一致，记下差异，再决定发版。不依赖 Claude 桌面版 Remote Control。

- **本机就是 Mac**：本机编译、打包、测试（本机装了 AgileShot 可直接用它的 MCP 操作界面）。第 1、3 节不用看。
- **本机不是 Mac**：远程 Mac 只装 CI 或 Release 出的包来测，不在远程 Mac 上从源码编译。

## 1. 出测试包

| 情况 | 做法 |
|---|---|
| 发版前验收、测已发版本 | 用 Release 里的 Mac 包 |
| 改动已推到远端 | 直接在那个分支上手动触发 release.yml，不打 tag。Tauri 选 `platforms=macos`、`test_build=true`；Qt 选 `platforms=macos`（Qt 在分支上跑本来就只传 artifact，不建 Release）。**不另推测试分支，也不为此问用户推送** |
| 改动只在本地 | 照项目推送规则推送，再按上一行 |

选构建机：

- 默认走自托管 runner：Mac 读 `MAC_RUNNER`，Linux 读 `LINUX_RUNNER`（多为 GitHub 组织的组织级 runner）。触发前经凭据工具（sigil）查变量的实际值和 runner 是否在线。
- 项目没配 runner 变量，或 runner 离线、任务一直排队没人接：可以走 GitHub 托管机。变量已配但要临时用托管机时，手动触发勾 `hosted_runner=true`。改用托管机时告诉用户一声。不轮换账号，不借别的仓库出包。
- 工作流还没有 `platforms` / `test_build` / `hosted_runner` 这些输入的，先按框架模板补上再触发。

下载：经凭据工具从 GitHub 下载 artifact 或 Release 资产到本机，再用 Reeve 的 `sftp_upload` 传到 Mac。记下版本、提交号、运行链接、构建机（自托管或托管）、sha256。

## 2. 找测试机，选测试方式

1. **找机器**：用 Reeve 的 `list_servers` 找系统为 Darwin、项目记忆里登记为测试机的那台。没连 Reeve，或没有登记的 Mac，就告诉用户、记为未测，停下。不凭 Reeve 列表自己挑机器。
2. **查 AgileShot**（每个会话查一次）：
   - 工具清单里有绑在这台 Mac 上的 AgileShot 工具（Reeve 转出的 `x_<名>__permissions_status`、`x_<名>__screenshot_fullscreen` 等）：调 `permissions_status` 和 `get_screen_info`，通了走 **A**。不通就按报错请用户在 Mac 上处理（鼠键授权、录屏或辅助功能权限、主程序没开）。
   - 没有这些工具：用 `ssh_exec` 跑 `ls /Applications/*.app/Contents/MacOS/agileshot-mcp ~/Applications/*.app/Contents/MacOS/agileshot-mcp`。
     - 装了：请用户在 Reeve「外部 MCP → 经 SSH 在服务器上运行」里选这台 Mac，点「自动查找 AgileShot」，复核时点「应用推荐设置」，然后重新查。
     - 没装：先看项目记忆里这台 Mac 有没有「装 / 不装 AgileShot」的记录。没有就问用户一次要不要装，答案按机器记进记忆，以后不再问。同意装：下载 AgileShot 最新 Release 的 Mac 包传上去，用户在 Mac 上装好、授权后重新查。不装：走 **B**。
3. 机器别名、Reeve 里的服务名、装不装 AgileShot，这类信息记进项目记忆，不写进技能。

## 3. 装包

- `.dmg` 用 `hdiutil attach` 挂载后拷出 `.app`；`.app.tar.gz` 直接 `tar xzf`；`.pkg` 要管理员权限，请用户装。放到测试目录即可，不必进「应用程序」。已有同名应用时先改名备份，别直接覆盖。
- 启动前跑 `codesign --verify --deep --strict <app>` 和 `spctl -a -vv <app>`，记下签名、公证结果。
- 已装过正式版时，先备份数据目录（`~/Library/Application Support/<identifier>`，Qt 应用还有 `~/Library/Preferences/<域名>.plist`），改名加 `-bak`，测完按需还原。别动用户自己的数据。

## 4. 逐项验证

先列清单：本次改动的功能，加上 Windows 已验收、在 Mac 上容易不同的地方：快捷键 Cmd / Ctrl、路径和分隔符、网卡名、拖拽和剪贴板、窗口按钮和菜单、托盘或菜单栏图标、子进程 shell（`sh -c`）、只为 Windows 写的功能。

**A：配合 AgileShot**

- 启动：`launch_app`，或 `ssh_exec` 跑 `open <app>`。
- 看：`screenshot_window` / `screenshot_fullscreen`、`list_ui_elements`、`read_window_text`。
- 操作：`click_element_by_id`、`click_text`、`type_text`、`press_key`、`window_control`。
- 焦点乱跳、打不进字时先跑 `input_health_check`。
- 每一项留一张截图作证据。

**B：只用 Mac 自带能力**（经 Reeve 的 `ssh_exec`）

- 启动用 `open`；`osascript -e 'tell application "System Events" to …'` 读界面元素、点按钮、按键；看状态用 `log show --predicate …`、应用自己的日志、`defaults read`。
- 需要用户在「系统设置 › 隐私与安全性 › 辅助功能」放行 `/usr/sbin/sshd-keygen-wrapper`。SSH 里 `screencapture` 没有录屏权限，只截到壁纸，靠界面元素和日志判断。
- 视觉效果、最小化这类拿不准的项列出来，请用户在远程桌面上手点确认。
- 不往项目仓库里放自制的界面工具。

两种方式都要遵守：

- 系统权限框、应用里的审批卡看清再逐个点，**不写脚本自动批准**。
- 要账号或模型的功能，用用户给的测试 Key。Key 不写进记忆、报告、提交和命令日志，测完提醒用户可以作废。
- 每项记：预期、Mac 实际、Windows 表现、是否对齐、代码位置。改代码前先问用户；改完推送后按第 1 节重新出包复测。

**测 AgileShot 自己**：测试包放测试目录运行，不覆盖 `/Applications` 里正在当遥控器的那份。先确认两份能同时运行（单实例锁、本地套接字）；不能就走 B，或请用户手点。

## 5. 常见坑

- **焦点每 0.25 秒乱跳、输入框打不进字**：远程桌面断线把某个键卡在按下。A 用 `input_health_check` 处理；B 从 SSH 补发松开没用，要用户在远程桌面里按一下那个键。
- **最小化验证不了**：有的远程会话里所有窗口（连访达）都最小化不了，请用户在远程桌面上手点确认。
- **启动时弹「××想要使用钥匙串中的…，不能验证真实性」**：钥匙串条目只认建它的签名团队。没签名的包会这样，重新打包会再弹。正式包每次用同一证书签，升级不会弹；正式包也弹，就是签名身份变了，要查。
- Tauri：`decorations: false` 的窗口在 Mac 是 Borderless，系统不让最小化，要给窗口补 Titled 样式。不设菜单时是英文默认菜单；自定义菜单时「编辑」菜单不能省，网页里的 ⌘C / ⌘V 靠它。系统自动加的菜单项要中文，`Info.plist` 设 `CFBundleDevelopmentRegion` 为 `zh_CN`。
- Qt：没装中文翻译（`qtbase_zh_CN.qm`）时标准对话框和右键菜单是英文；`QSettings` 在 Mac 写 plist 不写注册表；macdeployqt 后再往包里加文件要重新签名。
- 往 `.app` 里写文件（pip 装包、生成缓存）会破坏签名，正式包会被系统拦。运行时数据要写到应用数据目录。
- 只有 Windows 的能力（便携运行时下载、Windows 专用 DLL）在 Mac 上要隐藏入口或换实现，别让按钮点了才报错。
- 测试机是 Intel 时只能实测 x86_64 包；arm64 包是交叉编译出来的，只证明能编，报告里写「arm64 未实测」。

## 6. 交付

写一份测试报告：机器（系统版本、架构）、测试方式（A 或 B）、包来源（版本、提交号、CI 运行或 Release 链接、构建机、sha256、签名和公证结果）、逐项结果表、没对齐的问题和代码位置、没测的项和原因。全部对齐或用户接受遗留问题后，再进入发版。
