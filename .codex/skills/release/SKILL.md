---
name: release
description: |
  按产品和平台选择本地或 CI 构建，验证后按授权范围发布。
  触发场景：选择目标、打包前检查、验证产物、按项目渠道发布。
  触发词：发版、打包、构建、release、签名、平台测试
---

# /release - 发布新版本

<!-- tauri-targets:begin -->
保留本机 Windows 签名流程，Android 从实际工程核对，不假设存在 mobile-tauri 子目录。

先读 `selfhosted-runner`，逐产品和架构选择构建与测试环境。Windows 和 Android APK 优先本地。Linux、macOS 仅在用户为该目标明确配置并启用时才用自托管构建机，未配置沿用原流程。iOS 仅在有目标且获授权时用合适的 Mac 核对 Xcode、测试、签名和分发。

本机是 Mac 时优先本机测试，否则使用用户为该项目配置并授权的 Mac。测试机和构建机独立选择。没有兼容设备或连接失败时记录未测项，不能用交叉编译成功代替实测。

以下按所选目标执行。仅在选中对应 CI 时执行推标签触发、等待、下载和切换执行器的步骤。纯本地构建跳过这些步骤，使用项目已有脚本和签名工具。混合构建先检查触发范围，按同一版本和提交合并已验证产物。缺少必需签名或目标时停止对应发布。试包不发布。旧示例中的仓库、账号和渠道只适用于项目已启用的方案。
<!-- tauri-targets:end -->

先确认版本和发布范围，再分平台构建、签名和验收，最后按项目配置更新分发渠道。

> 仅当该目标交由 CI 构建时跳过本地打包，验收时仍需核实实际签名。

## 执行流程

### 第一步：读取当前版本和发布配置

```bash
Read src-tauri/tauri.conf.json  # 读取当前 version 和 productName
```

检查是否存在发布配置文件 `.claude/release-config.json`：
- **存在**：读取配置，跳到第三步
- **不存在**：进入第二步（首次配置）

### 第二步：首次配置（仅首次执行）

使用 AskUserQuestion 询问以下信息：

**问题1**：源码仓库的 GitHub remote 名称是什么？
- 选项：`github`、`origin`、自定义

**问题2**：需要支持哪些平台？
- 选项（多选）：`Windows`、`macOS`、`Linux`
- 默认推荐：Windows + macOS（Linux AppImage 体积大约 80MB）

**问题3**：请提供以下信息（自由文本）：
- 源码仓库 GitHub URL（如 `https://github.com/user/my-app`）
- Release 仓库 Gitee URL（如 `https://gitee.com/user/my-app-release`）
- Release 仓库 GitHub URL（如 `https://github.com/user/my-app-release`）
- 本地 Release 仓库（Gitee）路径
- 本地 Release 仓库（GitHub）路径
- 主分支名（master/main）

将信息保存到 `.claude/release-config.json`：

```json
{
  "appName": "<从 tauri.conf.json 的 productName 读取>",
  "githubRemote": "github",
  "platforms": ["windows", "macos"],
  "sourceRepoUrl": "https://github.com/user/my-app",
  "releaseRepoGiteeUrl": "https://gitee.com/user/my-app-release",
  "releaseRepoGithubUrl": "https://github.com/user/my-app-release",
  "localReleaseGiteePath": "<绝对路径>",
  "localReleaseGithubPath": "<绝对路径>",
  "mainBranch": "master"
}
```

> `platforms` 用于核对目标范围。实际 CI 矩阵以工作流为准，下载表格和更新清单按已验证产物生成。
> 修改平台配置后，需同步更新 `.github/workflows/release.yml` 的构建矩阵。

### 第三步：询问发布信息

使用 AskUserQuestion 询问：

**问题1**：新版本号是什么？（当前: {当前版本}）
- 选项：patch、minor、major 三档各自算出具体号再列，外加自定义；按改动推荐的那档放第一个并标「(推荐)」
- 🔴 版本号**每一位满 10 进 1**（见 release-publish「🔴 版本号规则」）：`1.2.9` 的 patch 是 `1.3.0`，`1.9.x` 的 minor 是 `2.0.0`，不出现 `1.10.0` 这类两位数段；算出来重复的号只列一次

**问题2**：更新说明（将写入 README.md 版本历史）

### 第四步：激活 release-publish 技能

```
Skill(release-publish)
```

### 第五步：按目标构建

1. 仅在正式发布时同步项目实际版本源。核对提交范围，排除不属于本次发布的改动。
2. 本地目标使用对应工程已有的构建和签名脚本，记录版本、提交及产物目录。Windows 核对平台签名，Android 核对签名和版本码。
3. CI 目标先确认工作流会调度的作业和执行器。仅在授权且符合触发条件时推送指定引用，跟踪到结束并取得相应产物。纯本地构建直接进入第六步。

### 第六步：汇总本地产物和 CI 产物

按产品、版本和架构隔离输出，逐项对照计划和实际构建记录。核对安装包、更新签名和测试结果。缺包时先检查对应任务或本地输出，禁止用旧包补齐。仅在核对通过后更新下载页和清单。

**桌面文件示例，按实际包格式及更新协议核对**：
- Windows (2 个): `*.exe` + `*.exe.sig`
- macOS ARM (3 个): `*aarch64.dmg` + `*aarch64.app.tar.gz` + `*aarch64.app.tar.gz.sig`
- macOS Intel (3 个): `*x64.dmg` + `*x64.app.tar.gz` + `*x64.app.tar.gz.sig`
- Linux (3 个): `*.AppImage` + `*.AppImage.sig` + `*.deb`

使用已记录的产物目录。仅在无法定位用户另行提供的文件时询问路径。

### 第七步：执行发布后半段（本地处理）

产物汇总且校验通过后，仅执行已启用渠道的步骤。

1. 复制所有产物到两个 release 仓库的 `releases/vX.Y.Z/` 目录
2. 读取 `.sig` 文件生成 `update.json`（**仅包含已配置平台**，Gitee 版 + GitHub 版）
3. 提交 + pull rebase + 推送 release 仓库（Gitee 先推，GitHub 后推）
4. 输出完成报告

---

## AI 执行规则

### 配置管理
1. **首次自动配置**：首次执行时询问仓库信息和平台偏好，保存到 `.claude/release-config.json`
2. **后续自动读取**：后续发布直接读取配置，不再重复询问
3. **平台偏好持久化**：`platforms` 字段记录支持的平台，影响 CI 矩阵、产物清单、README 和 update.json

### 版本号
4. **全自动执行**：除询问版本号、更新说明和下载目录外，不再中途询问确认
5. **三处同步**：tauri.conf.json / Cargo.toml / package.json 版本号必须一致

### README 更新
6. **三处更新**：下载链接表格 + 版本历史条目 + 项目结构树
7. **两个仓库同步**：Gitee 和 GitHub release 仓库的 README.md 内容一致
8. **CI 产物文件名**：使用 `<productName>_` 作为前缀（从 tauri.conf.json 读取）
9. **按平台过滤**：下载表格和项目结构树只包含 `platforms` 配置中的平台

### 推送相关
10. 仅在采用发布仓库时，通过项目指定工具核对实际远端分支与提交，先解决冲突。
11. **Gitee 优先推送**：release 仓库先推 Gitee（主更新端点），后推 GitHub（备份）
12. **Git remote 名**：从 release-config.json 读取
13. 仅在所选工作流需要时，经授权通过项目指定的远端工具推送标签。

### CI 与产物处理
14. 本地任务使用项目脚本，CI 任务使用工作流。两者分别检查签名和输出。
15. **核对更新签名**：从实际本地或 CI 输出中取得对应的 .sig 并校验
16. **Claude 生成 update.json**：读取 `.sig` 文件内容写入 update.json（仅包含已配置平台）
17. **Claude 推送 release 仓库**：复制产物 + update.json 后本地推送到 Gitee/GitHub
