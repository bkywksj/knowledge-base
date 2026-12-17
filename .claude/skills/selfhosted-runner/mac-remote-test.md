# Mac 实机验证

适用于 Tauri 和 Qt 项目：确认 Windows 上的功能在 Mac 上表现一致，记下差异，再决定发版。不依赖 Claude 桌面版 Remote Control。

- **本机就是 Mac**：本机编译、打包、测试（本机装了 AgileShot 可直接用它的 MCP 操作界面）。第 1、3 节不用看。
- **本机不是 Mac**：代码只在 Windows 改。**测改动一律传代码**（补丁传到 Mac，在固定源码目录里增量编译），不管改动推没推送。只有发版验收才用 runner / CI 出的正式包。

## 1. 选路

**默认走 1A。** 只要是在验证代码改动（修 bug、做功能、Mac 适配），不管改动推没推送，都走 1A。「改动已经推到远端」**不是**走 CI 的理由。

只有下面几种情况才走 1B：

- 发版前验收，或者用户点名要测 CI / Release 出的正式包；
- 要验证的就是打包本身：公证、`.dmg` / `.pkg` 安装包、entitlements、应用内升级、CI 工作流改动；
- 这个项目在 Mac 上还没有 1A 脚本，而且现在补不起来（缺工具链等）。这时先告诉用户原因，再走 1B。

| 走法 | 内容 |
|---|---|
| **1A 快速迭代** | 补丁 + Mac 增量编译 + Developer ID 签名，几秒到几分钟一轮。不为测试推送，不打 CI 包 |
| **1B CI 正式包** | CI 签名 + 公证，一轮 30 分钟以上（还要排队） |

### 1A. 快速迭代（补丁 + 增量编译）

Mac 上的目录（按框架和项目分，和 Windows 一一对应）：

```
~/dev/
  src/<qt|tauri>/<项目>/     源码，git 仓库；只打补丁，不在这里手改
  src/_deps-cache/<项目>/    第三方源码缓存（Mac 直连 GitHub 慢）
  build/<qt|tauri>/<项目>/   编译目录，和源码分开，可以随时删
  patches/<项目>/<日期-序号>.patch
  stage/<项目>/              签好名、等着替换的 .app
  logs/                      每轮编译日志
  bin/<项目>-build.sh        重置基准 → 打补丁 → 增量编译 → 签名 → 放进 stage
  bin/<项目>-install.sh      替换 /Applications 里的包并重启，--rollback 回退
```

每一轮：

1. Windows 上导出改动：`git diff <基准提交> > <日期-序号>.patch`（包含没提交的改动）。Mac 上的源码目录不联网拉代码，Mac 上没有这个基准提交时，再用 `git bundle create <名>.bundle <基准分支>` 一起传（改动已推送也一样）。
2. 用 Reeve 的 `sftp_upload` 传到 Mac 的 `~/dev/patches/<项目>/`。
3. Mac 上跑 `~/dev/bin/<项目>-build.sh [--base <bundle 或提交>] <补丁...>`，再跑 `~/dev/bin/<项目>-install.sh`。
4. 按第 4 节测。没过就在 Windows 改完再来一轮；过了，从 Windows 用 sigil 推送一次。不用每试一次就推一次、打一次包。

规则：

- **签名**：用 Mac 专用钥匙串里的 Developer ID 证书，和 CI 正式包是同一个签名身份，不公证。这样替换后屏幕录制、辅助功能授权不会丢。签名前先把专用钥匙串加回搜索列表（CI 跑完会清掉搜索链）。不用临时签名，否则每换一次包授权就失效。
- **工具链**沿用打包机现有的（Qt 可只读用 runner 工作目录里那份），不另装。**不往 `~/actions-runner*/_work` 写任何东西**，免得和 CI 互相覆盖。
- Mac 上不配 Git 账号、不推送。万一要在 Mac 上临时改，导出补丁，经 Reeve 下载回 Windows，打上补丁后照常提交。
- 项目还没有 build / install 脚本时，先照已有项目的脚本（如 `~/dev/bin/agileshot-build.sh`）写一份，首轮编译慢，之后就快了。Qt 用 CMake 增量编译加 macdeployqt；Tauri 用 `pnpm tauri build --bundles app`，`CARGO_TARGET_DIR` 指向 `~/dev/build/tauri/<项目>`。`src/` 首次用 bundle 初始化。
- 快速迭代的包只用于自测，不能代替发版验收，也不交给用户。

### 1B. CI 正式包

| 情况 | 做法 |
|---|---|
| 发版前验收、测已发版本 | 用 Release 里的 Mac 包 |
| 符合上面 1B 条件、还没发版（如验公证、安装包、发版前试包） | 在已推送的分支上手动触发 release.yml，不打 tag。Tauri 选 `platforms=macos`、`test_build=true`；Qt 选 `platforms=macos`（Qt 在分支上跑本来就只传 artifact，不建 Release）。不另推测试分支 |

选构建机：

- 默认走自托管 runner：Mac 读 `MAC_RUNNER`，Linux 读 `LINUX_RUNNER`（多为 GitHub 组织的组织级 runner）。触发前经凭据工具（sigil）查变量的实际值和 runner 是否在线。
- 项目没配 runner 变量，或 runner 离线、任务一直排队没人接：可以走 GitHub 托管机。变量已配但要临时用托管机时，手动触发勾 `hosted_runner=true`。改用托管机时告诉用户一声。不轮换账号，不借别的仓库出包。
- 工作流还没有 `platforms` / `test_build` / `hosted_runner` 这些输入的，先按框架模板补上再触发。

下载：经凭据工具从 GitHub 下载 artifact 或 Release 资产到本机，再用 Reeve 的 `sftp_upload` 传到 Mac。记下版本、提交号、运行链接、构建机（自托管或托管）、sha256。

## 2. 找测试机，选测试方式

1. **找机器**：用 Reeve 的 `list_servers` 找系统为 Darwin、项目记忆里登记为测试机的那台。没连 Reeve，或没有登记的 Mac，就告诉用户、记为未测，停下。不凭 Reeve 列表自己挑机器。
2. **查 AgileShot**（每个会话查一次，只看正式版 Reeve）：
   - Reeve 转出的工具（直连，或经智码 `call_local_mcp` 转接的 `reeve`）里，有绑在这台 Mac 上的 AgileShot 工具（`x_<名>__permissions_status`、`x_<名>__screenshot_fullscreen` 等）：调 `permissions_status` 和 `get_screen_info`，通了走 **A**。不通就按报错请用户在 Mac 上处理（鼠键授权、录屏或辅助功能权限、主程序没开）。
   - 没有这些工具：用 `ssh_exec` 跑 `ls /Applications/*.app/Contents/MacOS/agileshot-mcp ~/Applications/*.app/Contents/MacOS/agileshot-mcp`。
     - 装了：请用户在 Reeve「外部 MCP → 经 SSH 在服务器上运行」里选这台 Mac，点「自动查找 AgileShot」，复核时点「应用推荐设置」，然后重新查。
     - 没装：先看项目记忆里这台 Mac 有没有「装 / 不装 AgileShot」的记录。没有就问用户一次要不要装，答案按机器记进记忆，以后不再问。同意装：下载 AgileShot 最新 Release 的 Mac 包传上去，用户在 Mac 上装好、授权后重新查。不装：走 **B**。
3. 机器别名、Reeve 里的服务名、装不装 AgileShot、`~/dev` 下有哪些项目和脚本，这类信息记进项目记忆，不写进技能。

## 3. 装 CI 包（1B 用；1A 由 install 脚本负责）

- `.dmg` 用 `hdiutil attach` 挂载后拷出 `.app`；`.app.tar.gz` 直接 `tar xzf`；`.pkg` 要管理员权限，请用户装。放到测试目录即可，不必进「应用程序」。已有同名应用时先改名备份，别直接覆盖。
- 启动前跑 `codesign --verify --deep --strict <app>` 和 `spctl -a -vv <app>`，记下签名、公证结果。
- 已装过正式版时，先备份数据目录（`~/Library/Application Support/<identifier>`，Qt 应用还有 `~/Library/Preferences/<域名>.plist`），改名加 `-bak`，测完按需还原。别动用户自己的数据。
- **发版验收查全部二进制**：挂载 DMG 后，对包内每个 Mach-O（可执行文件、`.dylib`、framework、sidecar）查 `lipo -archs` 和 `otool -l` 里 `LC_BUILD_VERSION` 的 `minos`：架构要和包名一致，最低系统版本不能高于项目下限。只看主程序会漏掉依赖。建议在 Mac 上放一个固定的验收脚本（签名、公证、Gatekeeper、架构、minos 一次查完），脚本位置记进项目记忆。
- **用户要求装成正式版**（替换 `/Applications` 里那份，不是测试）时按这个顺序做：
  1. 核对 DMG 的 sha256 与验收过的那份一致。
  2. 按上一条备份数据目录。
  3. 退出旧版，以进程是否还在为准（见第 5 节 -128）。等十几秒仍在才 `pkill -TERM` 主程序，不碰其他进程。
  4. 旧包移到 `~/dev/stage/<项目>-<旧版本>-backup.app`，不删，回退时移回去。
  5. 用 `ditto` 从 DMG 拷入 `/Applications`（保留签名和公证票据），装好后在原位重跑 `codesign --verify --deep --strict` 和 `spctl -a -vv`。
  6. `open` 启动，确认进程起来并持续运行，删掉传上去的临时 DMG。
  7. 告诉用户：备份放在哪、哪些旧子进程还在（见第 5 节）。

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
- 每项记：预期、Mac 实际、Windows 表现、是否对齐、代码位置。改代码前先问用户；改完按 1A 再来一轮。

**测 AgileShot 自己**：AgileShot 既是被测程序又是遥控器。1A 的 install 脚本替换后会重启它，等它起来、`permissions_status` 通了再继续；替换坏了用 `--rollback` 回退。测 CI 包时放测试目录运行，不覆盖 `/Applications` 里那份，先确认两份能同时运行（单实例锁、本地套接字），不能就走 B 或请用户手点。

## 5. 常见坑

- **焦点每 0.25 秒乱跳、输入框打不进字**：远程桌面断线把某个键卡在按下。A 用 `input_health_check` 处理；B 从 SSH 补发松开没用，要用户在远程桌面里按一下那个键。
- **最小化验证不了**：有的远程会话里所有窗口（连访达）都最小化不了，请用户在远程桌面上手点确认。
- **启动时弹「××想要使用钥匙串中的…，不能验证真实性」/ 换包后授权没了**：签名身份变了。钥匙串条目和隐私授权都认签名身份，临时签名的包每次都不一样。快速迭代也要用 Developer ID 签。
- **签名时找不到证书**：CI 跑完把专用钥匙串移出了搜索列表，签名前加回去。
- Tauri：`decorations: false` 的窗口在 Mac 是 Borderless，系统不让最小化，要给窗口补 Titled 样式。不设菜单时是英文默认菜单；自定义菜单时「编辑」菜单不能省，网页里的 ⌘C / ⌘V 靠它。系统自动加的菜单项要中文，`Info.plist` 设 `CFBundleDevelopmentRegion` 为 `zh_CN`。
- Qt：没装中文翻译（`qtbase_zh_CN.qm`）时标准对话框和右键菜单是英文；`QSettings` 在 Mac 写 plist 不写注册表；macdeployqt 后再往包里加文件要重新签名；CMake 自动重新配置可能把已剔掉的链接参数带回来，脚本里每次都重新 configure。
- 往 `.app` 里写文件（pip 装包、生成缓存）会破坏签名，正式包会被系统拦。运行时数据要写到应用数据目录。
- 只有 Windows 的能力（便携运行时下载、Windows 专用 DLL）在 Mac 上要隐藏入口或换实现，别让按钮点了才报错。
- **`osascript … to quit` 报 -128「用户已取消」**：应用可能已经退出，只是 AppleScript 回执被取消。不要据此判定失败，也不要直接强杀，以 `pgrep` 查主程序进程为准。
- **换包后旧的子进程还在**：MCP 服务、sidecar 这类由别的客户端（Reeve、Claude 等，常经 SSH）拉起的进程不会随主程序重启，还在跑旧二进制，有的路径指向已删除或已改名的旧 `.app`。这些进程不归你管，不要杀，请用户在客户端里重连。包名或路径改过的，提醒用户把客户端里配置的路径改成新路径。
- 测试机是 Intel 时只能实测 x86_64 包；arm64 包是交叉编译出来的，只证明能编，报告里写「arm64 未实测」。

## 6. 交付

写一份测试报告：机器（系统版本、架构）、测试方式（A 或 B）、包来源（1A：基准提交和补丁名；1B：版本、提交号、CI 运行或 Release 链接、构建机、sha256、签名和公证结果）、逐项结果表、没对齐的问题和代码位置、没测的项和原因。发版前必须用 1B 的正式包再验一遍。全部对齐或用户接受遗留问题后，再进入发版。
