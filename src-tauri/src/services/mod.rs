pub mod ai;
// AI 会话整体操作：分叉 / 克隆、导出 Markdown
pub mod ai_conversation;
pub mod ai_import;
pub mod anthropic;
pub mod app_lock;
pub mod asr;
pub mod asset_path;
pub mod cards;
// AI 回答的引用标记解析 + 白名单校验（模型自报的引用编号不可直接采信）
pub mod citations;
pub mod attachment;
pub mod config;
pub mod converter;
// Excel 二维数据集识别：区域切分 + 表头启发式 + 字段画像（全确定性规则，不用 LLM）
// 纯算法、无 calamine 依赖，故双端可编
pub mod dataset_detect;
// 数据集入库编排：解析 → 识别 → 落库。依赖 excel_parser，仅桌面端
pub mod dataset;
pub mod daily;
pub mod daily_import;
pub mod data_dir;
pub mod db_recovery;
// 外部 AI 客户端一键接入（连接层）：Claude Code / Codex 多实例、Claude Desktop、Cursor、DeepSeek Harness 的配置读写
pub mod client_integration;
// 外部 AI 客户端一键接入（规则层）：CLAUDE.md / AGENTS.md 里的托管区，启动时自动更新
pub mod guidance;
// DeepSeek Harness 一键接入：读写 ~/.dsh/cordis.patch.yml 里本应用那段带标记的块（与 reeve 同一份实现）
pub mod dsh_patch;
// 紧急待办全屏窗口仅桌面端（移动端无多窗口概念）
#[cfg(desktop)]
pub mod emergency_window;
// 主窗口「所在显示器」记忆与纠偏：唤回 / 插拔副屏后放回用户上次所在的屏（仅桌面端）
#[cfg(desktop)]
// Excel 解析仅桌面端：calamine 在 Android target 编译失败
// （T-M013 移动端导入改单文件模式后再决定是否引入）
#[cfg(desktop)]
pub mod excel_parser;
// Excel 导入为笔记：解析 + 渲染 + 落盘源文件，依赖 excel_parser，仅桌面端
#[cfg(desktop)]
pub mod excel_import;
pub mod export;
pub mod export_html;
pub mod export_merge;
// Word 导出仅桌面端：docx_rs 在 Android target 编译失败
#[cfg(desktop)]
pub mod export_word;
pub mod folder;
pub mod folder_encrypt;
pub mod folder_watch;
pub mod hash;
pub mod hidden_pin;
pub mod http_client;
pub mod image;
pub mod image_download;
// 被空行截断的 <img>（Word 自动 alt 带空行）推送前修好写回，旧版客户端同步下来也能显示
pub mod img_tag_repair;
pub mod legacy_api_url;
pub mod model_service;
pub mod import;
pub mod import_attachments;
pub mod import_video_attachments;
pub mod links;
pub mod markdown;
// 外部 MCP server 子进程管理仅桌面端：rmcp transport-child-process 在桌面端 dependencies
// 移动端 fork/spawn 受限，砍掉外部 MCP，仅保留 in-memory 内置 server（kb-core）
#[cfg(desktop)]
pub mod mcp_client;
// MCP HTTP 服务：把自家知识库暴露给外部 agent。仅桌面端
// （移动端没有"被别的进程连"的场景，也不该在手机上开监听端口）
#[cfg(desktop)]
pub mod mcp_http;
// 局域网同步服务端：把本机局域网库目录按同步接口暴露给别的设备。桌面常驻；手机在「当主机」页面开着时临时提供
pub mod lan_server;
// 局域网同步主机端编排：开关 / 配对 / 本机中转同步源 / 租约
pub mod lan_sync;
// 局域网同步 mDNS（换 IP 后按证书指纹找回主机）：主机广播、客户端查找，桌面 / 手机都用
pub mod lan_discovery;
// Rust 调应用自有 Kotlin 类的公共件（借 Context 的 ClassLoader）。仅 Android
#[cfg(target_os = "android")]
pub mod android_jni;
pub mod note;
pub mod note_excerpt;
// 笔记任务：汇总笔记里的 Markdown 任务框，勾选写回笔记和外部 md
pub mod note_tasks;
#[cfg(desktop)]
pub mod ocr;
// macOS 零二进制 OCR（Apple Vision FFI）；仅 macOS 编译
#[cfg(target_os = "macos")]
pub mod mac_ocr;
pub mod orphan_scan;
pub mod pdf;
// Markdown 正文 → 纯文本（搜索摘要、白板笔记卡片共用）
pub mod plain_text;
// 笔记 pop-out 窗口仅桌面端（移动端改 Modal）
#[cfg(desktop)]
pub mod popout_window;
pub mod dataview;
pub mod plugin;
pub mod project;
pub mod prompt;
// 待办提醒自定义提示音文件管理（复制进 app_data_dir 以落进 assetProtocol scope）
pub mod reminder_sound;
pub mod push;
pub mod quick_capture;
pub mod safe_filename;
pub mod search;
// 全局快捷键仅桌面端可用
#[cfg(desktop)]
pub mod shortcut;
pub mod skills;
pub mod scratch_policy;
pub mod snapshot;
pub mod source_file;
pub mod source_writeback;
pub mod sync;
pub mod sync_scheduler;
pub mod sync_v1;
pub mod sync_v1_scheduler;
pub mod tag;
pub mod task_reminder;
pub mod task_attachment;
// 待办桌面便签：多窗口仅桌面端
#[cfg(desktop)]
pub mod task_widget;
// 便签置顶时贴边自动隐藏（后台轮询光标），仅桌面端
#[cfg(desktop)]
pub mod task_widget_dock;
pub mod tasks;
pub mod template;
pub mod trash;
// 更新包后台下载 / 续传换源 / 验签（tauri-plugin-updater 仅桌面端）
#[cfg(desktop)]
pub mod updater_download;
// 出网 URL 的 SSRF 校验，仅供剪藏 / 外链图片用（AI / WebDAV / S3 走用户自填地址，不适用）
pub mod url_safety;
pub mod vault;
pub mod video;
// 视频编码探测（读 MP4 box，判断是否 HEVC）
pub mod video_probe;
// HEVC → H.264 转码（Windows：按需下载 ffmpeg）
pub mod video_transcode;
pub mod web_clip;
pub mod webdav;
pub mod whiteboard;
pub mod window_size;
// Windows 消息过滤：拦掉 Alt 触发的系统菜单模态循环（无边框窗口白屏卡死根因）
#[cfg(target_os = "windows")]
pub mod win_msg_guard;
