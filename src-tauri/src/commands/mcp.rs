//! MCP Commands：把同进程内的 in-memory MCP server 暴露给前端
//!
//! 这一组 IPC 走"双层"路径：
//!   前端 invoke("mcp_internal_call_tool", ...)
//!     → commands::mcp::* (本文件)
//!     → state.mcp_internal (rmcp client)
//!     → kb_core::KbServer (in-process MCP server，通过 tokio::io::duplex 通信)
//!     → SQL on shared db
//!
//! 看似绕了一圈，但好处：
//!   1) 自家 AI 对话页和外部 Claude Desktop 用完全同一份工具实现（kb-core 27 工具）
//!   2) 后续接外部 MCP server 时（GitHub / Filesystem / 高德地图…）可以走同样的 client API
//!   3) 协议统一，UI 不需要区分"原生工具"和"外部工具"

use std::path::PathBuf;

use rmcp::model::CallToolRequestParams;
use serde::Serialize;
use serde_json::Value as JsonValue;

use crate::models::{McpServer, McpServerInput};
use crate::services::client_integration::{
    self, client_entry_name, CliInstance, CliKind, CommandRepair,
};
use crate::services::guidance::{self, GuidanceOutdated, GuidanceState};
use crate::state::AppState;

/// 主应用编译时被 tauri-build 注入的 target triple，
/// 用来构造 sidecar binary 名字（与 scripts/build-mcp.mjs 的命名一致）
const TARGET_TRIPLE: &str = env!("TAURI_ENV_TARGET_TRIPLE");

/// app_config 里持久化"AI 是否允许写"的 key。默认值缺失视为 true，
/// 兼容老版本——升级前 in-memory MCP 永远 writable，不能升级后突然把用户的 AI 锁死。
const AI_WRITABLE_KEY: &str = "ai_writable";

/// kb-core 14 个写工具的精确名单。命中即在 in-memory MCP 入口处拦截。
/// 不用前缀匹配是怕将来加只读但前缀冲突的工具（如 add_search_filter）误伤。
/// 🔴 kb-core 新增写工具时必须同步加到这里，否则关掉「AI 写权限」也拦不住它。
const KB_WRITE_TOOLS: &[&str] = &[
    "create_note",
    "create_note_from_template",
    "create_folder",
    "rename_folder",
    "move_folder",
    "reorder_folders",
    "create_task",
    "update_note",
    "update_task",
    "delete_note",
    "restore_note_from_trash",
    "move_notes_batch",
    "add_tag_to_note",
    "remove_tag_from_note",
];

/// 是否是 kb-core 写工具之一。
/// 暴露给 `services::skills::dispatch_kb_internal` 共用同一份名单。
pub(crate) fn is_kb_write_tool(name: &str) -> bool {
    KB_WRITE_TOOLS.contains(&name)
}

/// 读 app_config 里的 ai_writable 标志，缺失/解析失败按 true 处理（向后兼容）。
/// 暴露给 `services::skills::dispatch_kb_internal` 在 AI 对话路径上同样拦截写工具。
pub(crate) fn read_ai_writable(state: &AppState) -> bool {
    match state.db.get_config(AI_WRITABLE_KEY) {
        Ok(Some(v)) => v != "0",
        _ => true,
    }
}

/// 编译时把 docs/mcp-setup.md 内嵌进 binary，供前端「详细文档」弹窗用。
/// 路径相对当前文件：src/commands/mcp.rs → ../../../docs/mcp-setup.md
/// 文件不存在时编译期即失败（强约束，避免运行时 404）
const MCP_SETUP_DOC: &str = include_str!("../../../docs/mcp-setup.md");

/// 返回 docs/mcp-setup.md 的全文 markdown，前端在 Modal 里用 react-markdown 渲染
#[tauri::command]
pub fn mcp_get_setup_doc() -> &'static str {
    MCP_SETUP_DOC
}

/// 设置页 "MCP 服务器" 卡片的运行时信息
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpRuntimeInfo {
    /// in-memory MCP server 是否就绪
    pub internal_ready: bool,
    /// kb-mcp sidecar binary 在本机的绝对路径（None 表示找不到，提示用户先 pnpm build:mcp）
    pub sidecar_binary_path: Option<String>,
    /// 知识库 db 绝对路径，给 Claude Desktop config JSON 用
    pub db_path: String,
    /// Host target triple（如 x86_64-pc-windows-msvc）
    pub target_triple: String,
    /// 当前操作系统（"windows" / "macos" / "linux"），方便前端选择对应的配置示例
    pub os: String,
    /// 客户端配置里本应用条目的名字（开发版与正式版不同，见 [`client_entry_name`]）
    pub entry_name: String,
}

/// 设置页用：拿 sidecar 路径 + db 路径，生成客户端配置 JSON
#[tauri::command]
pub fn mcp_runtime_info(state: tauri::State<'_, AppState>) -> Result<McpRuntimeInfo, String> {
    // db 路径：与 lib.rs setup 里 Database::init 用的同一逻辑
    let prefix = if cfg!(debug_assertions) { "dev-" } else { "" };
    let db_path = state.data_dir.join(format!("{}app.db", prefix));

    Ok(McpRuntimeInfo {
        internal_ready: state.mcp_internal.is_some(),
        sidecar_binary_path: locate_sidecar_binary().map(|p| p.to_string_lossy().into_owned()),
        db_path: db_path.to_string_lossy().into_owned(),
        target_triple: TARGET_TRIPLE.to_string(),
        os: std::env::consts::OS.to_string(),
        entry_name: client_entry_name().to_string(),
    })
}

/// 设置页「手动配置」用：CLAUDE.md 托管区 + settings.json 片段（路径都填好）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeCodeTemplate {
    /// CLAUDE.md 里本应用的托管区（带首尾标记：手动粘贴进去以后也能被识别、随版本自动更新）
    pub claude_md: String,
    /// ~/.claude.json 的 mcpServers 片段（只读模式）
    pub settings_snippet_readonly: String,
    /// 同上但 args 加了 --writable，让 LLM 能改笔记
    pub settings_snippet_writable: String,
}

/// 拼手动配置要用的文本，sidecar 路径 / db 路径都填好
#[tauri::command]
pub fn mcp_get_claude_md_template(
    state: tauri::State<'_, AppState>,
) -> Result<ClaudeCodeTemplate, String> {
    let db_path_str = kb_db_path(&state).to_string_lossy().to_string();
    let sidecar = locate_sidecar_binary()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| "<请先 pnpm build:mcp 编译 sidecar>".to_string());

    Ok(ClaudeCodeTemplate {
        claude_md: guidance::wrapped_body(CliKind::ClaudeCode),
        settings_snippet_readonly: build_settings_snippet(&sidecar, &db_path_str, false),
        settings_snippet_writable: build_settings_snippet(&sidecar, &db_path_str, true),
    })
}

/// 知识库 db 路径：与 lib.rs setup 里 Database::init 用的同一逻辑
fn kb_db_path(state: &AppState) -> PathBuf {
    let prefix = if cfg!(debug_assertions) { "dev-" } else { "" };
    state.data_dir.join(format!("{}app.db", prefix))
}

fn build_settings_snippet(sidecar: &str, db: &str, writable: bool) -> String {
    let mut args = vec!["--db-path".to_string(), db.to_string()];
    if writable {
        args.push("--writable".to_string());
    }
    let cfg = serde_json::json!({
        "mcpServers": {
            client_entry_name(): {
                "command": sidecar,
                "args": args,
            }
        }
    });
    serde_json::to_string_pretty(&cfg).unwrap_or_else(|_| "{}".to_string())
}

/// 找 kb-mcp binary：优先主 exe 同目录（externalBin 打包后位置 = cargo workspace target/<profile>/）
/// dev 期主 exe 与 sidecar 都在 target/debug/，安装后 externalBin 也在主 exe 旁边
pub(crate) fn locate_sidecar_binary() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;

    let exe_suffix = if cfg!(target_os = "windows") {
        ".exe"
    } else {
        ""
    };
    // 候选 1：dev 期 cargo build -p kb-mcp 出来的产物（无 triple 后缀）
    let dev_path = dir.join(format!("kb-mcp{}", exe_suffix));
    if dev_path.exists() {
        return Some(dev_path);
    }
    // 候选 2：Tauri externalBin 打包后通常去掉 triple 直接放主 exe 旁边
    // 但少数版本会保留带 triple 的名字，加 fallback
    let triple_path = dir.join(format!("kb-mcp-{}{}", TARGET_TRIPLE, exe_suffix));
    if triple_path.exists() {
        return Some(triple_path);
    }
    None
}

/// tools/list 返回的单条工具描述（裁剪过，前端只需要必要字段）
#[derive(Debug, Serialize)]
pub struct McpToolInfo {
    /// 工具名（如 "search_notes"）
    pub name: String,
    /// 描述（喂给 LLM 用的自然语言说明）
    pub description: Option<String>,
    /// 入参 JSON Schema（前端可用 react-jsonschema-form 自动生成表单）
    pub input_schema: JsonValue,
}

/// 列出 in-memory MCP server 暴露的所有工具（kb-core 的 27 个）
#[tauri::command]
pub async fn mcp_internal_list_tools(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<McpToolInfo>, String> {
    let client = state
        .mcp_internal
        .as_ref()
        .ok_or_else(|| "in-memory MCP server 未就绪（启动初始化失败，详见 log）".to_string())?
        .clone();

    let tools = client
        .list_all_tools()
        .await
        .map_err(|e| format!("list_tools 失败: {e}"))?;

    let infos = tools
        .into_iter()
        .map(|t| McpToolInfo {
            name: t.name.into(),
            description: t.description.map(|d| d.into()),
            // input_schema 是 Arc<JsonObject>，转成 JsonValue 给前端
            input_schema: JsonValue::Object((*t.input_schema).clone()),
        })
        .collect();

    Ok(infos)
}

/// 调用 in-memory MCP server 的工具，返回 LLM 拿到的原始 JSON 字符串
///
/// 前端传 arguments 用 JSON object（serde_json::Value::Object）；
/// 返回 content 列表里的第一个 text block（kb-core 27 工具都返回单段 text）
#[tauri::command]
pub async fn mcp_internal_call_tool(
    state: tauri::State<'_, AppState>,
    name: String,
    arguments: Option<JsonValue>,
) -> Result<String, String> {
    // 写工具拦截：用户在设置页/AI 问答页关掉了"允许 AI 修改"时，写工具一律拒掉
    // 不去重启 KbServer（成本高），而是在 in-memory client 调用前网关拦截
    if is_kb_write_tool(&name) && !read_ai_writable(&state) {
        return Err(format!(
            "AI 写权限已关闭。要让 AI 修改你的知识库，请到 设置 → MCP 服务器 \
             或 AI 问答页顶部 打开「允许 AI 修改我的知识库」开关。\
             被拦截的工具：{name}"
        ));
    }

    let client = state
        .mcp_internal
        .as_ref()
        .ok_or_else(|| "in-memory MCP server 未就绪".to_string())?
        .clone();

    // arguments 必须是 JsonObject；前端传 null 或 undefined 都映射为 None
    let args_object = match arguments {
        Some(JsonValue::Object(m)) => Some(m),
        Some(JsonValue::Null) | None => None,
        Some(other) => {
            return Err(format!(
                "arguments 必须是 JSON object 或 null，收到: {}",
                other
            ));
        }
    };

    // CallToolRequestParams 是 #[non_exhaustive]，必须用 builder
    let mut req = CallToolRequestParams::new(name.clone());
    if let Some(obj) = args_object {
        req = req.with_arguments(obj);
    }

    let result = client
        .call_tool(req)
        .await
        .map_err(|e| format!("call_tool({name}) 失败: {e}"))?;

    // 把 content 列表里的 text block 拼起来返回（27 工具都是单段 text）
    let mut out = String::new();
    for c in &result.content {
        if let Some(text) = c.as_text() {
            out.push_str(&text.text);
        }
    }
    if result.is_error.unwrap_or(false) {
        return Err(format!("工具返回错误: {out}"));
    }
    Ok(out)
}

// ─── 内置 in-memory MCP 写权限开关（前端控制） ──────────────────

/// 读当前 in-memory MCP 是否允许 AI 调用写工具。默认 true（兼容旧版）
#[tauri::command]
pub fn mcp_get_ai_writable(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    Ok(read_ai_writable(&state))
}

/// 切换内置 in-memory MCP 的 AI 写权限。立即生效（下一次 call_tool 会读最新值）
#[tauri::command]
pub fn mcp_set_ai_writable(
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    state
        .db
        .set_config(AI_WRITABLE_KEY, if enabled { "1" } else { "0" })
        .map_err(|e| e.to_string())
}

// ─── 外部 AI 客户端（kb-mcp sidecar）写权限总闸 ─────────────────

/// 读「允许外部 AI 修改」。缺失视为允许（兼容旧版：升级前外部客户端只看 --writable）
#[tauri::command]
pub fn mcp_get_external_writable(state: tauri::State<'_, AppState>) -> Result<bool, String> {
    let v = state
        .db
        .get_config(kb_core::discovery::EXTERNAL_WRITABLE_KEY)
        .map_err(|e| e.to_string())?;
    Ok(v.as_deref() != Some("0"))
}

/// 设置「允许外部 AI 修改」。sidecar 启动时读一次，所以外部客户端要重连 MCP（或新开会话）才生效
#[tauri::command]
pub fn mcp_set_external_writable(
    state: tauri::State<'_, AppState>,
    enabled: bool,
) -> Result<(), String> {
    state
        .db
        .set_config(
            kb_core::discovery::EXTERNAL_WRITABLE_KEY,
            if enabled { "1" } else { "0" },
        )
        .map_err(|e| e.to_string())
}

// ─── #5: 工具白名单（按需裁剪工具集省 token，内部 + 外部都生效） ──────

/// app_config 里持久化「保留哪些 MCP 工具」的 key。value = JSON 字符串数组。
/// 空数组 / 缺失 = 不过滤（保留全部 27 个）。
const TOOL_WHITELIST_KEY: &str = "mcp_tool_whitelist";

/// 工具目录条目（给设置页勾选用）
#[derive(Serialize)]
pub struct McpToolCatalogItem {
    pub name: String,
    pub description: String,
}

/// 全量工具目录（27 个，name + description），不受白名单影响。
/// 设置页用它渲染勾选清单——必须拿全集，不能用已裁剪的 in-memory tools/list。
#[tauri::command]
pub fn mcp_list_all_tools() -> Vec<McpToolCatalogItem> {
    kb_core::KbServer::all_tools_catalog()
        .into_iter()
        .map(|(name, description)| McpToolCatalogItem { name, description })
        .collect()
}

/// 读当前工具白名单（保留哪些工具）。空数组 = 不过滤（全部 27 个）。
#[tauri::command]
pub fn mcp_get_tool_whitelist(
    state: tauri::State<'_, AppState>,
) -> Result<Vec<String>, String> {
    match state.db.get_config(TOOL_WHITELIST_KEY) {
        Ok(Some(v)) => serde_json::from_str(&v).map_err(|e| e.to_string()),
        Ok(None) => Ok(vec![]),
        Err(e) => Err(e.to_string()),
    }
}

/// 设置工具白名单（保留哪些工具）。空数组 = 清除过滤、保留全部。
/// 生效时机：自家 AI 对话 = 重启应用；外部客户端 = 重连 kb-mcp（无需改客户端配置）。
#[tauri::command]
pub fn mcp_set_tool_whitelist(
    state: tauri::State<'_, AppState>,
    tools: Vec<String>,
) -> Result<(), String> {
    let json = serde_json::to_string(&tools).map_err(|e| e.to_string())?;
    state
        .db
        .set_config(TOOL_WHITELIST_KEY, &json)
        .map_err(|e| e.to_string())
}

// ─── M5-2: 外部 MCP server CRUD + 调用代理 ─────────────────────

/// 列出所有用户加的外部 MCP server
#[tauri::command]
pub fn mcp_list_servers(state: tauri::State<'_, AppState>) -> Result<Vec<McpServer>, String> {
    state.db.list_mcp_servers().map_err(|e| e.to_string())
}

/// 创建一个新的 MCP server
#[tauri::command]
pub fn mcp_create_server(
    state: tauri::State<'_, AppState>,
    input: McpServerInput,
) -> Result<McpServer, String> {
    state
        .db
        .create_mcp_server(&input)
        .map_err(|e| e.to_string())
}

// ─── #8 插件层（方案 A：插件 = 外部 MCP server，进程隔离） ──────────

/// 从 kb-plugin.json 清单一键安装插件（= 创建一个外部 MCP server）。
/// `base_dir` = 清单文件所在目录，用于把清单 args/env 里的 `${PLUGIN_DIR}` 还原成绝对路径。
#[tauri::command]
pub fn plugin_install_from_manifest(
    state: tauri::State<'_, AppState>,
    manifest_json: String,
    base_dir: Option<String>,
) -> Result<McpServer, String> {
    let input = crate::services::plugin::PluginService::manifest_to_input(
        &manifest_json,
        base_dir.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    state.db.create_mcp_server(&input).map_err(|e| e.to_string())
}

/// 从 kb-plugin.json 文件路径一键安装：读文件 → base_dir = 文件父目录 → 解析 → 创建 server。
/// 前端选好清单文件后直接传路径即可，无需前端读文件。
#[tauri::command]
pub fn plugin_install_from_file(
    state: tauri::State<'_, AppState>,
    path: String,
) -> Result<McpServer, String> {
    let p = std::path::Path::new(&path);
    let manifest = std::fs::read_to_string(p).map_err(|e| format!("读取插件清单失败: {e}"))?;
    let base_dir = p.parent().map(|d| d.to_string_lossy().to_string());
    let input = crate::services::plugin::PluginService::manifest_to_input(
        &manifest,
        base_dir.as_deref(),
    )
    .map_err(|e| e.to_string())?;
    state.db.create_mcp_server(&input).map_err(|e| e.to_string())
}

/// 生成插件脚手架（Node stdio MCP server 模板），返回创建的插件目录绝对路径。
#[tauri::command]
pub fn plugin_scaffold(parent_dir: String, name: String) -> Result<String, String> {
    crate::services::plugin::PluginService::scaffold(&parent_dir, &name).map_err(|e| e.to_string())
}

/// 更新已有 server 配置；同时让正在运行的 client 失效（下次访问会用新配置 spawn）
#[tauri::command]
pub async fn mcp_update_server(
    state: tauri::State<'_, AppState>,
    id: i64,
    input: McpServerInput,
) -> Result<McpServer, String> {
    let server = state
        .db
        .update_mcp_server(id, &input)
        .map_err(|e| e.to_string())?;
    #[cfg(desktop)]
    state.mcp_external.disconnect(id).await;
    Ok(server)
}

/// 删除 server，同时清掉 client 缓存（子进程会被回收，仅桌面端有缓存）
#[tauri::command]
pub async fn mcp_delete_server(state: tauri::State<'_, AppState>, id: i64) -> Result<bool, String> {
    #[cfg(desktop)]
    state.mcp_external.disconnect(id).await;
    state.db.delete_mcp_server(id).map_err(|e| e.to_string())
}

/// 启用/禁用 server。禁用时清掉 client 缓存，确保下次访问会拒掉
#[tauri::command]
pub async fn mcp_set_server_enabled(
    state: tauri::State<'_, AppState>,
    id: i64,
    enabled: bool,
) -> Result<(), String> {
    state
        .db
        .set_mcp_server_enabled(id, enabled)
        .map_err(|e| e.to_string())?;
    #[cfg(desktop)]
    if !enabled {
        state.mcp_external.disconnect(id).await;
    }
    let _ = enabled; // 移动端避免未使用警告
    Ok(())
}

/// 列出指定外部 server 暴露的工具（首次会触发 spawn + 握手）
/// 仅桌面端：移动端无 fork/spawn 子进程能力
#[cfg(desktop)]
#[tauri::command]
pub async fn mcp_external_list_tools(
    state: tauri::State<'_, AppState>,
    server_id: i64,
) -> Result<Vec<McpToolInfo>, String> {
    let server = state
        .db
        .get_mcp_server(server_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("MCP server {} 不存在", server_id))?;

    let client = state
        .mcp_external
        .get_or_spawn(&server)
        .await
        .map_err(|e| e.to_string())?;

    let tools = client
        .list_all_tools()
        .await
        .map_err(|e| format!("list_tools 失败: {e}"))?;

    let infos = tools
        .into_iter()
        .map(|t| McpToolInfo {
            name: t.name.into(),
            description: t.description.map(|d| d.into()),
            input_schema: JsonValue::Object((*t.input_schema).clone()),
        })
        .collect();

    Ok(infos)
}

/// 调用指定外部 server 的工具
/// 仅桌面端：移动端无 fork/spawn 子进程能力
#[cfg(desktop)]
#[tauri::command]
pub async fn mcp_external_call_tool(
    state: tauri::State<'_, AppState>,
    server_id: i64,
    name: String,
    arguments: Option<JsonValue>,
) -> Result<String, String> {
    let server = state
        .db
        .get_mcp_server(server_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("MCP server {} 不存在", server_id))?;

    let client = state
        .mcp_external
        .get_or_spawn(&server)
        .await
        .map_err(|e| e.to_string())?;

    let args_object = match arguments {
        Some(JsonValue::Object(m)) => Some(m),
        Some(JsonValue::Null) | None => None,
        Some(other) => {
            return Err(format!(
                "arguments 必须是 JSON object 或 null，收到: {}",
                other
            ));
        }
    };

    let mut req = CallToolRequestParams::new(name.clone());
    if let Some(obj) = args_object {
        req = req.with_arguments(obj);
    }

    let result = client
        .call_tool(req)
        .await
        .map_err(|e| format!("call_tool({name}) 失败: {e}"))?;

    let mut out = String::new();
    for c in &result.content {
        if let Some(text) = c.as_text() {
            out.push_str(&text.text);
        }
    }
    if result.is_error.unwrap_or(false) {
        return Err(format!("工具返回错误: {out}"));
    }
    Ok(out)
}

// ─── 一键接入：单实例客户端（Claude Desktop / Cursor / DeepSeek Harness）────────
//
// 配置读写（合并 / 备份 / 原子写）在 services::client_integration；这里只定位文件、拼参数、转发。

/// 一键安装的单实例客户端。Claude Code / Codex 有多实例，走下面的 `mcp_*_cli_instance`
#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallTarget {
    ClaudeDesktop,
    Cursor,
    /// DeepSeek Harness：写家目录级补丁 ~/.dsh/cordis.patch.yml（对所有 profile 生效），
    /// 只动本应用那段带标记的块，见 [`crate::services::dsh_patch`]
    Dsh,
}

/// 一键安装结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallResult {
    /// 实际写入的配置文件绝对路径
    pub config_path: String,
    /// 是否新建了文件（true=新建，false=合并到已有配置）
    pub created_new: bool,
    /// 是否已有同名条目（已合并更新，提示用户）
    pub overwritten: bool,
    /// 写入的条目名（开发版 / 正式版不同）
    pub entry_name: String,
}

/// sidecar 路径 + 启动参数（`--db-path <库> [--writable]`）
fn sidecar_and_args(state: &AppState, writable: bool) -> Result<(String, Vec<String>), String> {
    let sidecar = locate_sidecar_binary()
        .ok_or_else(|| "找不到 kb-mcp binary，请先 pnpm build:mcp".to_string())?;
    let mut args = vec![
        "--db-path".to_string(),
        kb_db_path(state).to_string_lossy().into_owned(),
    ];
    if writable {
        args.push("--writable".to_string());
    }
    Ok((sidecar.to_string_lossy().into_owned(), args))
}

fn locate_target(target: &InstallTarget) -> Result<PathBuf, String> {
    match target {
        InstallTarget::ClaudeDesktop => client_integration::locate_claude_desktop_config()
            .ok_or_else(|| "无法定位 Claude Desktop 配置目录".to_string()),
        InstallTarget::Cursor => client_integration::locate_cursor_config()
            .ok_or_else(|| "无法定位 Cursor 配置目录".to_string()),
        InstallTarget::Dsh => client_integration::locate_dsh_config().ok_or_else(|| {
            "无法定位 DeepSeek Harness 配置文件 ~/.dsh/cordis.patch.yml".to_string()
        }),
    }
}

/// 一键把 kb-mcp sidecar 装到指定客户端的配置文件里（合并，不覆盖其它 server；改写前备份）
#[tauri::command]
pub fn mcp_install_to_client(
    state: tauri::State<'_, AppState>,
    target: InstallTarget,
    writable: bool,
) -> Result<InstallResult, String> {
    let (sidecar, args) = sidecar_and_args(&state, writable)?;
    let name = client_entry_name();
    let path = locate_target(&target)?;
    let (created_new, overwritten) = match target {
        InstallTarget::Dsh => {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            client_integration::install_dsh_at(&path, name, &sidecar, &args)?
        }
        InstallTarget::ClaudeDesktop | InstallTarget::Cursor => client_integration::install_entry_at(
            &path,
            name,
            serde_json::json!({ "command": sidecar, "args": args }),
        )?,
    };
    Ok(InstallResult {
        config_path: path.to_string_lossy().into_owned(),
        created_new,
        overwritten,
        entry_name: name.to_string(),
    })
}

/// 卸载结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UninstallResult {
    pub config_path: String,
    /// 是否真的删除了（false = 文件里本来就没有本 build 的条目）
    pub removed: bool,
}

/// 一键从客户端配置中移除本 build 的条目（保留其它 server 与顺序，改写前备份）
#[tauri::command]
pub fn mcp_uninstall_from_client(target: InstallTarget) -> Result<UninstallResult, String> {
    let path = locate_target(&target)?;
    let name = client_entry_name();
    let removed = match target {
        InstallTarget::Dsh => client_integration::remove_dsh_at(&path, name)?,
        InstallTarget::ClaudeDesktop | InstallTarget::Cursor => {
            client_integration::remove_entry_at(&path, name)?
        }
    };
    Ok(UninstallResult {
        config_path: path.to_string_lossy().into_owned(),
        removed,
    })
}

/// 检查指定客户端是否已接入本 build 的条目，前端拿来决定按钮状态
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInstallStatus {
    pub config_path: String,
    pub config_exists: bool,
    pub installed: bool,
    /// 已装的话，args 里是否带 --writable
    pub writable: bool,
}

#[tauri::command]
pub fn mcp_check_install_status(target: InstallTarget) -> Result<ClientInstallStatus, String> {
    let path = locate_target(&target)?;
    let name = client_entry_name();
    let config_path = path.to_string_lossy().into_owned();
    let (config_exists, installed, writable) = match target {
        InstallTarget::Dsh => {
            let exists = path.exists();
            let (installed, writable) = if exists {
                client_integration::dsh_status_at(&path, name)?
            } else {
                (false, false)
            };
            (exists, installed, writable)
        }
        InstallTarget::ClaudeDesktop | InstallTarget::Cursor => {
            let st = client_integration::json_entry_status(&path, name)?;
            (st.config_exists, st.installed, st.writable)
        }
    };
    Ok(ClientInstallStatus {
        config_path,
        config_exists,
        installed,
        writable,
    })
}

// ─── 一键接入：命令行客户端多实例（Claude Code / Codex）──────────────
//
// 每个实例 = 连接配置（.claude.json / config.toml）+ 规则文件（CLAUDE.md / AGENTS.md），
// 接入时两样一起写，取消接入时一起删。前端传回的配置路径必须是扫描出来的实例之一。

/// 设置页实例列表的一行
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliInstanceInfo {
    pub kind: CliKind,
    pub config_path: String,
    pub guidance_path: String,
    pub is_global: bool,
    pub instance_number: Option<u32>,
    pub config_exists: bool,
    pub installed: bool,
    pub writable: bool,
    /// 规则文件现状；读失败时为 None，原因在 `error`
    pub guidance_state: Option<GuidanceState>,
    /// 配置 / 规则文件读不了、解析不了时的原因（如实显示，别把坏文件当成「未接入」）
    pub error: Option<String>,
}

/// 列出 Claude Code 与 Codex 的全部实例（全局一项 + 智码各实例）及接入状态
#[tauri::command]
pub fn mcp_list_cli_instances() -> Vec<CliInstanceInfo> {
    let name = client_entry_name();
    let mut out = Vec::new();
    for kind in [CliKind::ClaudeCode, CliKind::Codex] {
        for inst in client_integration::discover(kind) {
            let mut errors = Vec::new();
            let st = client_integration::cli_entry_status(&inst, name)
                .map_err(|e| errors.push(e))
                .unwrap_or_default();
            let guidance_state = guidance::read_guidance(&inst.guidance_path)
                .map(|t| guidance::detect_state(t.as_deref(), kind))
                .map_err(|e| errors.push(e))
                .ok();
            out.push(CliInstanceInfo {
                kind,
                config_path: inst.config_path.to_string_lossy().into_owned(),
                guidance_path: inst.guidance_path.to_string_lossy().into_owned(),
                is_global: inst.is_global,
                instance_number: inst.instance_number,
                config_exists: st.config_exists,
                installed: st.installed,
                writable: st.writable,
                guidance_state,
                error: (!errors.is_empty()).then(|| errors.join("；")),
            });
        }
    }
    out
}

/// 🔴 只认扫描出来的实例：前端传任意路径进来也写不了别的文件
fn resolve_instance(kind: CliKind, config_path: &str) -> Result<CliInstance, String> {
    client_integration::find_instance(kind, config_path)
        .ok_or_else(|| format!("没有找到这个客户端实例（{config_path}），请刷新列表后再试"))
}

/// 接入结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliInstallResult {
    pub config_path: String,
    pub guidance_path: String,
    pub created_new: bool,
    pub overwritten: bool,
    pub entry_name: String,
    /// 规则写进去了
    pub guidance_written: bool,
    /// 规则文件里有旧版长模板：没动它，前端接着问用户要不要替换
    pub legacy_found: bool,
    /// 连接已写好、但规则没写进去的原因（不让整个接入失败）
    pub guidance_error: Option<String>,
}

/// 接入一个实例：写连接条目 + 写规则托管区
#[tauri::command]
pub fn mcp_install_cli_instance(
    state: tauri::State<'_, AppState>,
    kind: CliKind,
    config_path: String,
    writable: bool,
) -> Result<CliInstallResult, String> {
    let inst = resolve_instance(kind, &config_path)?;
    let (sidecar, args) = sidecar_and_args(&state, writable)?;
    let name = client_entry_name();
    let (created_new, overwritten) = client_integration::install_cli(&inst, name, &sidecar, &args)?;

    let mut result = CliInstallResult {
        config_path: inst.config_path.to_string_lossy().into_owned(),
        guidance_path: inst.guidance_path.to_string_lossy().into_owned(),
        created_new,
        overwritten,
        entry_name: name.to_string(),
        guidance_written: false,
        legacy_found: false,
        guidance_error: None,
    };
    match guidance::read_guidance(&inst.guidance_path) {
        Ok(text) => {
            if guidance::detect_state(text.as_deref(), kind) == GuidanceState::Legacy {
                result.legacy_found = true;
            } else {
                match guidance::apply(&inst.guidance_path, kind) {
                    Ok(()) => result.guidance_written = true,
                    Err(e) => result.guidance_error = Some(e),
                }
            }
        }
        Err(e) => result.guidance_error = Some(e),
    }
    Ok(result)
}

/// 取消接入结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CliUninstallResult {
    pub config_path: String,
    /// 连接条目真删了
    pub removed: bool,
    /// 规则托管区真删了
    pub guidance_removed: bool,
}

/// 取消接入一个实例：删连接条目 + 删规则托管区（块外的内容不动）
#[tauri::command]
pub fn mcp_uninstall_cli_instance(
    kind: CliKind,
    config_path: String,
) -> Result<CliUninstallResult, String> {
    let inst = resolve_instance(kind, &config_path)?;
    let removed = client_integration::remove_cli(&inst, client_entry_name())?;
    let guidance_removed = guidance::remove(&inst.guidance_path)?;
    Ok(CliUninstallResult {
        config_path: inst.config_path.to_string_lossy().into_owned(),
        removed,
        guidance_removed,
    })
}

/// 规则文件的现在与写入后（设置页「查看 / 替换旧版规则」对比用）
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidancePreview {
    pub guidance_path: String,
    pub state: GuidanceState,
    /// 要写进去的那一段规则（带首尾标记）
    pub block: String,
    /// 现在的全文（文件不存在为空串）
    pub current: String,
    /// 写入后的全文
    pub next: String,
}

#[tauri::command]
pub fn mcp_preview_cli_guidance(
    kind: CliKind,
    config_path: String,
) -> Result<GuidancePreview, String> {
    let inst = resolve_instance(kind, &config_path)?;
    let current = guidance::read_guidance(&inst.guidance_path)?;
    let state = guidance::detect_state(current.as_deref(), kind);
    let current = current.unwrap_or_default();
    let next = guidance::merge(&current, kind);
    Ok(GuidancePreview {
        guidance_path: inst.guidance_path.to_string_lossy().into_owned(),
        state,
        block: guidance::wrapped_body(kind),
        current,
        next,
    })
}

/// 写入 / 更新一个实例的规则（含替换旧版长模板，前端先给用户看过对比）
#[tauri::command]
pub fn mcp_apply_cli_guidance(kind: CliKind, config_path: String) -> Result<(), String> {
    let inst = resolve_instance(kind, &config_path)?;
    guidance::apply(&inst.guidance_path, kind)
}

/// 启动时检查的结果
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientAutoUpdateReport {
    /// 已静默修正 sidecar 路径的配置文件（只改路径、不影响内容，不问）
    pub commands: Vec<CommandRepair>,
    /// 规则过期、要问用户「全部更新 / 稍后」的实例（空 = 不弹窗）
    pub outdated: Vec<GuidanceOutdated>,
    /// 当前规则签名：前端「稍后」时记下，签名没变就不再弹
    pub signature: String,
}

/// 启动时跑一次：
/// - sidecar 路径失效（换了安装目录）的条目直接改成当前路径（改前备份）；
/// - 已接入实例里过期的规则**只列出、不改写**，由前端弹窗问用户。
///
/// 没接入的实例一律不碰。单个文件出错只记日志。
#[tauri::command]
pub fn mcp_auto_update_clients() -> ClientAutoUpdateReport {
    let commands = locate_sidecar_binary()
        .map(|s| client_integration::repair_commands(client_entry_name(), &s))
        .unwrap_or_default();
    if !commands.is_empty() {
        log::info!("[mcp] 启动时修正 sidecar 路径 {} 处", commands.len());
    }
    ClientAutoUpdateReport {
        commands,
        outdated: guidance::outdated(),
        signature: guidance::signature(),
    }
}

// ─── MCP HTTP 服务（把自家知识库暴露给外部 agent）─────────────
//
// 与上面那套 in-memory 的区别：in-memory 是"自家 AI 消费自家工具"，
// 这套是"别人的 agent 通过 HTTP 消费我们的工具"。共用同一份 KbServer 实现。
// 仅桌面端：移动端不该开监听端口。

/// 读 HTTP 服务配置（供设置页回显）
#[cfg(desktop)]
#[tauri::command]
pub fn get_mcp_http_config(
    state: tauri::State<'_, AppState>,
) -> Result<serde_json::Value, String> {
    use crate::services::mcp_http as h;
    let get = |k: &str| state.db.get_config(k).ok().flatten().unwrap_or_default();
    Ok(serde_json::json!({
        "enabled": get(h::KEY_ENABLED) == "1",
        "port": get(h::KEY_PORT).parse::<u16>().unwrap_or(h::DEFAULT_PORT),
        "token": get(h::KEY_TOKEN),
        "writable": get(h::KEY_WRITABLE) == "1",
        "bindLan": get(h::KEY_BIND_LAN) == "1",
    }))
}

/// 查询运行状态
#[cfg(desktop)]
#[tauri::command]
pub async fn get_mcp_http_status(
    state: tauri::State<'_, AppState>,
) -> Result<crate::services::mcp_http::McpHttpStatus, String> {
    Ok(state.mcp_http.status().await)
}

/// 重新生成访问 Token（旧 token 立即作废；服务在跑的话需要重启才生效）
#[cfg(desktop)]
#[tauri::command]
pub fn regenerate_mcp_http_token(state: tauri::State<'_, AppState>) -> Result<String, String> {
    use crate::services::mcp_http as h;
    let token = h::generate_token();
    state
        .db
        .set_config(h::KEY_TOKEN, &token)
        .map_err(|e| e.to_string())?;
    Ok(token)
}

/// 启动 / 重启 HTTP 服务。配置从入参落库后再按新配置起。
///
/// 没有 token 时会自动生成一个 —— 不给"裸奔"的可能。
#[cfg(desktop)]
#[tauri::command]
pub async fn start_mcp_http(
    state: tauri::State<'_, AppState>,
    port: u16,
    writable: bool,
    bind_lan: bool,
) -> Result<crate::services::mcp_http::McpHttpStatus, String> {
    use crate::services::mcp_http as h;

    let mut token = state
        .db
        .get_config(h::KEY_TOKEN)
        .ok()
        .flatten()
        .unwrap_or_default();
    if token.trim().is_empty() {
        token = h::generate_token();
        state
            .db
            .set_config(h::KEY_TOKEN, &token)
            .map_err(|e| e.to_string())?;
    }

    // 先落库再启动：这样即使启动失败，用户改的配置也留住了，不用重填
    let set = |k: &str, v: &str| state.db.set_config(k, v).map_err(|e| e.to_string());
    set(h::KEY_PORT, &port.to_string())?;
    set(h::KEY_WRITABLE, if writable { "1" } else { "0" })?;
    set(h::KEY_BIND_LAN, if bind_lan { "1" } else { "0" })?;
    set(h::KEY_ENABLED, "1")?;

    let db_path = state.data_dir.join(crate::db_file_name());
    let params = h::StartParams {
        db_path,
        port,
        token,
        writable,
        bind_lan,
    };
    h::start(&state.mcp_http, params)
        .await
        .map_err(|e| e.to_string())
}

/// 停止 HTTP 服务
#[cfg(desktop)]
#[tauri::command]
pub async fn stop_mcp_http(
    state: tauri::State<'_, AppState>,
) -> Result<crate::services::mcp_http::McpHttpStatus, String> {
    use crate::services::mcp_http as h;
    let _ = state.db.set_config(h::KEY_ENABLED, "0");
    state.mcp_http.stop().await;
    Ok(state.mcp_http.status().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_snippet_uses_build_entry_name() {
        let s = build_settings_snippet("kb-mcp", "x.db", true);
        let v: JsonValue = serde_json::from_str(&s).unwrap();
        let entry = &v["mcpServers"][client_entry_name()];
        assert_eq!(entry["command"], "kb-mcp");
        assert_eq!(entry["args"][2], "--writable");
    }
}
