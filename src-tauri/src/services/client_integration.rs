//! 外部 AI 客户端接入：把知识库的 MCP 条目写进各家客户端的配置文件（连接层）。
//!
//! 规则层（往 CLAUDE.md / AGENTS.md 写使用规则）在 [`crate::services::guidance`]，两边按同一套
//! 「全局 / 智码实例号」配对：接入时一起写，取消接入时一起删。
//!
//! ## 改写别人的配置文件：一律保守
//!
//! 这些文件是别的软件的主配置（`~/.claude.json` 还存着 Claude Code 的登录状态和会话记录），
//! 改坏了用户的客户端就起不来。所以：
//! - 读不了 / 解析不了 / 结构不对 → 报错不写，绝不拿空对象顶替后写回；
//! - 已有本应用条目 → 只改自己的键（command / args），用户在条目里加的键、环境变量、条目位置都保留；
//! - 写之前留备份（`<文件名>.kb.orig` 首次 + `<文件名>.kb.bak` 每次），写用临时文件 + 改名，不留半截文件；
//! - Codex 的 `config.toml` 用 toml_edit 只改 `[mcp_servers.<条目>]` 一节，注释 / 排版 / 键顺序不动。
//!
//! ## 多实例
//!
//! 智码给每个 Claude Code / Codex 实例一个独立目录（`~/.claude-instance-N` / `~/.codex-instance-N`，
//! 实例里设 `CLAUDE_CONFIG_DIR` / `CODEX_HOME` 指过去）。知识库不是从实例里启动的，读不到这些环境变量，
//! 所以按目录扫描：默认（全局）一项 + 扫到的每个实例一项，见 [`discover`]。
//!
//! ## 测试
//!
//! 所有涉及家目录的函数都有 `_with_home` 版本，单元测试传临时目录，不碰真实的 `~/.claude.json`。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

/// 外部客户端配置里本应用条目的名字。开发版与正式版分开（与 lib.rs 里 identifier / 库文件名的 dev 区分同一口径）：
/// 共用一个名字时，开发版一接入就把正式版那条改指到开发库，取消接入时两边一起没。
pub const fn client_entry_name() -> &'static str {
    if cfg!(debug_assertions) {
        "knowledge-base-dev"
    } else {
        "knowledge-base"
    }
}

/// 备份 / 临时文件名里的应用标记：`<文件名>.kb.orig` / `.kb.bak` / `.kb.tmp`
const BACKUP_TAG: &str = "kb";

/// 本地启动（stdio）条目里与之冲突的远程接法字段：用户手改成 `type: "http"` + `url` 后再一键接入，
/// 去掉它们，免得 `command` 与 `url` 并存。`type: "stdio"` 不冲突，保留。
const STDIO_CONFLICTS: &[&str] = &["url", "headers"];

/// 家目录：`HOME` 优先，Windows 下 `USERPROFILE` 兜底（与原先各客户端路径定位同一口径）
pub fn home_dir() -> Option<PathBuf> {
    std::env::var("HOME")
        .ok()
        .or_else(|| std::env::var("USERPROFILE").ok())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

// ─── 读 / 备份 / 原子写 ───────────────────────────────────────────

/// 读客户端 JSON 配置。返回 `(文件原本是否存在, 内容)`。
/// - 不存在 → `(false, {})`；空文件 → `(true, {})`
/// - 读失败 / 不是合法 JSON → 报错。绝不当成空对象继续，否则写回时会把用户整份配置清掉
pub(crate) fn read_client_config(path: &Path) -> Result<(bool, JsonValue), String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((false, serde_json::json!({})))
        }
        Err(e) => {
            return Err(format!(
                "读取 {} 失败（{e}）。为免覆盖你原来的内容，没有写入",
                path.display()
            ))
        }
    };
    // 有的编辑器会给 JSON 加 BOM，serde_json 不认；去掉再解析
    let text = raw.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok((true, serde_json::json!({})));
    }
    let value = serde_json::from_str(text).map_err(|e| {
        format!(
            "{} 不是合法的 JSON（{e}）。为免覆盖你原来的内容，没有写入；请先手动改正这个文件",
            path.display()
        )
    })?;
    Ok((true, value))
}

/// 读文本文件：不存在 → `(false, "")`；读失败 → 报错（绝不当空文件写回）
pub(crate) fn read_text(path: &Path) -> Result<(bool, String), String> {
    match std::fs::read_to_string(path) {
        Ok(s) => Ok((true, s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((false, String::new())),
        Err(e) => Err(format!(
            "读取 {} 失败（{e}）。为免覆盖你原来的内容，没有写入",
            path.display()
        )),
    }
}

/// 同目录兄弟文件名 `<原文件名>.<suffix>`（如 `.claude.json.kb.bak`）
fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "config".into());
    path.with_file_name(format!("{name}.{suffix}"))
}

/// 改写前备份非空的原文件，两份都在同目录：
/// - `<文件名>.kb.orig`：第一次改写之前的样子，之后不再覆盖 —— 找回用户最初那份就看它；
/// - `<文件名>.kb.bak`：这一次改写之前的样子，每次覆盖 —— 撤销最近一次改动就看它。
///
/// 用 `fs::copy` 而不是读出来再写：Unix 上连权限位一起复制，含 token 的配置不会因为多一份备份变成别人可读。
fn backup_file(path: &Path) -> std::io::Result<()> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_file() && meta.len() > 0 => {
            let orig = sibling_path(path, &format!("{BACKUP_TAG}.orig"));
            if !orig.exists() {
                std::fs::copy(path, &orig)?;
            }
            std::fs::copy(path, sibling_path(path, &format!("{BACKUP_TAG}.bak")))?;
            Ok(())
        }
        _ => Ok(()),
    }
}

/// 先 [`backup_file`]，再写同目录临时文件、改名替换。
/// - 目标是符号链接（dotfiles 仓库常这么管）→ 写到真实文件，不把链接换成普通文件
/// - Unix 上临时文件先抄原文件权限再改名，600 不会变成 644
/// - 写临时文件失败 → 删掉临时文件；改名失败（Windows 上目标被别的程序占着时会这样）→ 退回直接覆盖写，前面已有备份兜底
pub(crate) fn write_with_backup(path: &Path, content: &str) -> std::io::Result<()> {
    let target = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path)?,
        _ => path.to_path_buf(),
    };
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    backup_file(&target)?;
    let tmp = sibling_path(&target, &format!("{BACKUP_TAG}.tmp"));
    if let Err(e) = std::fs::write(&tmp, content) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(unix)]
    if let Ok(meta) = std::fs::metadata(&target) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        log::warn!(
            "[mcp] 改名替换 {} 失败（{e}），改为直接覆盖写",
            target.display()
        );
        let _ = std::fs::remove_file(&tmp);
        std::fs::write(&target, content)?;
    }
    Ok(())
}

fn write_err(path: &Path, e: std::io::Error) -> String {
    format!("写入 {} 失败: {e}", path.display())
}

// ─── JSON 客户端（Claude Code / Claude Desktop / Cursor）──────────────

fn not_object_error(file: &Path, what: &str) -> String {
    format!(
        "{} 里的{what}不是 JSON 对象。为免覆盖你原来的内容，没有写入；请先手动改正这个文件",
        file.display()
    )
}

/// 在 `root.mcpServers` 里合并写入 `name` 条目，返回原来是否已有这一条。
/// - 根 / `mcpServers` 存在却不是对象 → 报错，不拿空对象顶替
/// - 已有条目：只改 `fresh` 给出的键（command / args），去掉 [`STDIO_CONFLICTS`] 和非 stdio 的 `type`；
///   `env` 和用户自加的键（disabled / timeout 之类）原样保留，条目位置不变
fn upsert_client_entry(
    root: &mut JsonValue,
    file: &Path,
    name: &str,
    fresh: JsonValue,
) -> Result<bool, String> {
    let root_obj = root
        .as_object_mut()
        .ok_or_else(|| not_object_error(file, "最外层"))?;
    let servers = root_obj
        .entry("mcpServers")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| not_object_error(file, "「mcpServers」"))?;

    let existed = servers.contains_key(name);
    let mut entry = match servers.get(name) {
        Some(JsonValue::Object(m)) => m.clone(),
        _ => serde_json::Map::new(),
    };
    for k in STDIO_CONFLICTS {
        entry.shift_remove(*k);
    }
    if entry.get("type").and_then(|t| t.as_str()) != Some("stdio") {
        entry.shift_remove("type");
    }
    if let JsonValue::Object(fresh) = fresh {
        for (k, v) in fresh {
            entry.insert(k, v);
        }
    }
    servers.insert(name.to_string(), JsonValue::Object(entry));
    Ok(existed)
}

fn write_json(path: &Path, root: &JsonValue) -> Result<(), String> {
    let pretty =
        serde_json::to_string_pretty(root).map_err(|e| format!("序列化 JSON 失败: {e}"))?;
    write_with_backup(path, &pretty).map_err(|e| write_err(path, e))
}

/// 把条目写进 `path` 这个 JSON 客户端配置，返回 `(是否新建了文件, 是否已有同名条目)`
pub fn install_entry_at(path: &Path, name: &str, fresh: JsonValue) -> Result<(bool, bool), String> {
    let (existed_file, mut root) = read_client_config(path)?;
    let overwritten = upsert_client_entry(&mut root, path, name, fresh)?;
    write_json(path, &root)?;
    Ok((!existed_file, overwritten))
}

/// 从 `path` 删掉 `name` 条目，返回是否真删了。文件不存在 / 没有这一条 → `false`，不写；解析失败 → 报错不写。
pub fn remove_entry_at(path: &Path, name: &str) -> Result<bool, String> {
    let (existed_file, mut root) = read_client_config(path)?;
    if !existed_file {
        return Ok(false);
    }
    // shift_remove：后面的 server 依次前移、顺序不变（preserve_order 下 remove 是 swap_remove，会把最后一个挪过来）
    let removed = root
        .get_mut("mcpServers")
        .and_then(|s| s.as_object_mut())
        .and_then(|o| o.shift_remove(name))
        .is_some();
    if removed {
        write_json(path, &root)?;
    }
    Ok(removed)
}

/// 条目现状（前端显示「已接入 / 可写」，启动时据 command 判断要不要修正 sidecar 路径）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryStatus {
    pub config_exists: bool,
    pub installed: bool,
    /// args 里带 --writable
    pub writable: bool,
    /// 条目里的 command（sidecar 路径）
    pub command: Option<String>,
}

/// 读 JSON 客户端配置里本应用条目的现状。文件不存在 → 全 false；解析失败如实报错（别把坏文件显示成「未接入」）
pub fn json_entry_status(path: &Path, name: &str) -> Result<EntryStatus, String> {
    let (exists, root) = read_client_config(path)?;
    let mut st = EntryStatus {
        config_exists: exists,
        ..Default::default()
    };
    if let Some(entry) = root.get("mcpServers").and_then(|s| s.get(name)) {
        st.installed = true;
        st.writable = entry
            .get("args")
            .and_then(|a| a.as_array())
            .map(|arr| arr.iter().any(|v| v.as_str() == Some("--writable")))
            .unwrap_or(false);
        st.command = entry.get("command").and_then(|c| c.as_str()).map(String::from);
    }
    Ok(st)
}

/// 只改条目的 `command`（其余键一概不动），返回是否真改了。条目不存在 → `false`，不写。
fn set_json_command(path: &Path, name: &str, command: &str) -> Result<bool, String> {
    let (existed_file, mut root) = read_client_config(path)?;
    if !existed_file {
        return Ok(false);
    }
    let Some(entry) = root
        .get_mut("mcpServers")
        .and_then(|s| s.get_mut(name))
        .and_then(|e| e.as_object_mut())
    else {
        return Ok(false);
    };
    if entry.get("command").and_then(|c| c.as_str()) == Some(command) {
        return Ok(false);
    }
    entry.insert("command".into(), JsonValue::String(command.to_string()));
    write_json(path, &root)?;
    Ok(true)
}

// ─── Codex：config.toml 的 [mcp_servers.<条目>] ──────────────────────

/// Codex 条目里与本地启动冲突的远程接法字段（Codex 远程 MCP 用 `url` + `bearer_token_env_var`）
const CODEX_STDIO_CONFLICTS: &[&str] = &["url", "bearer_token_env_var", "http_headers"];

/// 读 Codex 配置：不存在 → 空文档；解析失败 → 报错不写
fn read_codex_doc(path: &Path) -> Result<(bool, toml_edit::DocumentMut), String> {
    let (exists, text) = read_text(path)?;
    let text = text.trim_start_matches('\u{feff}');
    let doc = text.parse::<toml_edit::DocumentMut>().map_err(|e| {
        format!(
            "{} 不是合法的 TOML（{e}）。为免覆盖你原来的内容，没有写入；请先手动改正这个文件",
            path.display()
        )
    })?;
    Ok((exists, doc))
}

fn not_table_error(file: &Path, what: &str) -> String {
    format!(
        "{} 里的{what}不是表。为免覆盖你原来的内容，没有写入；请先手动改正这个文件",
        file.display()
    )
}

/// 写入 / 更新 `[mcp_servers.<name>]`，返回 `(是否新建了文件, 是否已有同名条目)`。
/// 已有条目只改 command / args（去掉远程接法字段），`env`、超时之类用户加的键保留。
pub fn install_codex_at(
    path: &Path,
    name: &str,
    command: &str,
    args: &[String],
) -> Result<(bool, bool), String> {
    let (existed_file, mut doc) = read_codex_doc(path)?;
    let root = doc.as_table_mut();
    if !root.contains_key("mcp_servers") {
        let mut t = toml_edit::Table::new();
        // 只有子表时不单独输出一行空的 [mcp_servers]
        t.set_implicit(true);
        root.insert("mcp_servers", toml_edit::Item::Table(t));
    }
    let servers = root
        .get_mut("mcp_servers")
        .and_then(|i| i.as_table_mut())
        .ok_or_else(|| not_table_error(path, "「mcp_servers」"))?;
    let existed = servers.contains_key(name);
    if !existed {
        servers.insert(name, toml_edit::table());
    }
    let entry = servers
        .get_mut(name)
        .and_then(|i| i.as_table_like_mut())
        .ok_or_else(|| not_table_error(path, &format!("「mcp_servers.{name}」")))?;
    for k in CODEX_STDIO_CONFLICTS {
        entry.remove(k);
    }
    entry.insert("command", toml_edit::value(command));
    let mut arr = toml_edit::Array::new();
    for a in args {
        arr.push(a.as_str());
    }
    entry.insert("args", toml_edit::value(arr));
    write_with_backup(path, &doc.to_string()).map_err(|e| write_err(path, e))?;
    Ok((!existed_file, existed))
}

/// 删掉 `[mcp_servers.<name>]`，返回是否真删了；文件不存在 / 没有这一节 → `false`，不写
pub fn remove_codex_at(path: &Path, name: &str) -> Result<bool, String> {
    let (existed_file, mut doc) = read_codex_doc(path)?;
    if !existed_file {
        return Ok(false);
    }
    let removed = doc
        .get_mut("mcp_servers")
        .and_then(|i| i.as_table_like_mut())
        .and_then(|t| t.remove(name))
        .is_some();
    if removed {
        write_with_backup(path, &doc.to_string()).map_err(|e| write_err(path, e))?;
    }
    Ok(removed)
}

pub fn codex_entry_status(path: &Path, name: &str) -> Result<EntryStatus, String> {
    let (exists, doc) = read_codex_doc(path)?;
    let mut st = EntryStatus {
        config_exists: exists,
        ..Default::default()
    };
    if let Some(entry) = doc
        .get("mcp_servers")
        .and_then(|i| i.as_table_like())
        .and_then(|t| t.get(name))
        .and_then(|i| i.as_table_like())
    {
        st.installed = true;
        st.writable = entry
            .get("args")
            .and_then(|a| a.as_array())
            .map(|arr| arr.iter().any(|v| v.as_str() == Some("--writable")))
            .unwrap_or(false);
        st.command = entry.get("command").and_then(|c| c.as_str()).map(String::from);
    }
    Ok(st)
}

fn set_codex_command(path: &Path, name: &str, command: &str) -> Result<bool, String> {
    let (existed_file, mut doc) = read_codex_doc(path)?;
    if !existed_file {
        return Ok(false);
    }
    let Some(entry) = doc
        .get_mut("mcp_servers")
        .and_then(|i| i.as_table_like_mut())
        .and_then(|t| t.get_mut(name))
        .and_then(|i| i.as_table_like_mut())
    else {
        return Ok(false);
    };
    if entry.get("command").and_then(|c| c.as_str()) == Some(command) {
        return Ok(false);
    }
    entry.insert("command", toml_edit::value(command));
    write_with_backup(path, &doc.to_string()).map_err(|e| write_err(path, e))?;
    Ok(true)
}

// ─── DeepSeek Harness：~/.dsh/cordis.patch.yml ─────────────────────
//
// 不是 JSON：YAML 补丁列表，可能有 dsh 专用标签，所以不解析，只增删本应用带标记的那一段（dsh_patch 纯文本处理），
// 块外逐字节保留。写入同样走 write_with_backup（备份 + 原子写）。

/// 写入 / 更新本应用的 dsh 块，返回 `(是否新建了文件, 是否已有同名条目)`
pub fn install_dsh_at(
    path: &Path,
    name: &str,
    command: &str,
    args: &[&str],
) -> Result<(bool, bool), String> {
    use crate::services::dsh_patch;
    let (existed_file, text) = read_text(path)?;
    let overwritten = dsh_patch::has_entry(&text, name);
    let lines = dsh_patch::block_with_args(name, "知识库", command, args, &[]);
    let next = dsh_patch::upsert(&text, name, &lines)
        .map_err(|e| format!("{}：{e}", path.display()))?;
    write_with_backup(path, &next).map_err(|e| write_err(path, e))?;
    Ok((!existed_file, overwritten))
}

/// 删掉本应用的 dsh 块，返回是否真删了
pub fn remove_dsh_at(path: &Path, name: &str) -> Result<bool, String> {
    let (existed_file, text) = read_text(path)?;
    if !existed_file {
        return Ok(false);
    }
    match crate::services::dsh_patch::remove(&text, name)
        .map_err(|e| format!("{}：{e}", path.display()))?
    {
        Some((next, _)) => {
            write_with_backup(path, &next).map_err(|e| write_err(path, e))?;
            Ok(true)
        }
        None => Ok(false),
    }
}

/// 本应用的 dsh 块状态：`(已接入, 带 --writable)`
pub fn dsh_status_at(path: &Path, name: &str) -> Result<(bool, bool), String> {
    let (_, text) = read_text(path)?;
    Ok(match crate::services::dsh_patch::our_block(&text, name) {
        Some(lines) => (true, lines.iter().any(|l| l.contains("'--writable'"))),
        None => (false, false),
    })
}

// ─── 单实例客户端的配置路径 ───────────────────────────────────────

/// DeepSeek Harness 家目录级补丁 = ~/.dsh/cordis.patch.yml
pub fn locate_dsh_config() -> Option<PathBuf> {
    home_dir().map(|h| crate::services::dsh_patch::config_path(&h))
}

pub fn locate_claude_desktop_config() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let appdata = std::env::var("APPDATA").ok()?;
        return Some(
            PathBuf::from(appdata)
                .join("Claude")
                .join("claude_desktop_config.json"),
        );
    }
    #[cfg(target_os = "macos")]
    {
        let home = home_dir()?;
        return Some(home.join("Library/Application Support/Claude/claude_desktop_config.json"));
    }
    #[cfg(target_os = "linux")]
    {
        // Claude Desktop 暂不支持 Linux，但留个兼容路径（用户自定义安装时用）
        let home = home_dir()?;
        return Some(home.join(".config/Claude/claude_desktop_config.json"));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    None
}

pub fn locate_cursor_config() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let userprofile = std::env::var("USERPROFILE").ok()?;
        return Some(PathBuf::from(userprofile).join(".cursor").join("mcp.json"));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        return Some(home_dir()?.join(".cursor/mcp.json"));
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    None
}

// ─── 命令行客户端多实例（Claude Code / Codex）────────────────────────

/// 支持多实例 + 规则文件的命令行客户端（前端以 `"claude_code"` / `"codex"` 传入）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CliKind {
    ClaudeCode,
    Codex,
}

/// 一个可接入的命令行客户端实例：连接配置 + 规则文件，按「全局 / 智码实例号」配对
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliInstance {
    pub kind: CliKind,
    /// 连接配置：`.claude.json` / `config.toml`
    pub config_path: PathBuf,
    /// 规则文件：`CLAUDE.md` / `AGENTS.md`
    pub guidance_path: PathBuf,
    /// 默认（全局）那一项；始终列首位，文件不存在也能一键新建
    pub is_global: bool,
    /// 智码实例号（全局项为 None）
    pub instance_number: Option<u32>,
}

/// 扫描 home 下形如 `<prefix><N>` 的实例目录，返回 (实例号, 目录名) 升序。
/// 只认「前缀 + 纯数字」整段：`.claude-instance-` 不会误匹配 `.claude-dev-instance-`（智码开发版的实例，
/// 用的是开发版智码，不该被正式版知识库接管）。读目录失败 → 空列表（发现不报错）。
fn scan_instance_dirs(home: &Path, prefix: &str) -> Vec<(u32, String)> {
    let mut out: Vec<(u32, String)> = Vec::new();
    let Ok(rd) = std::fs::read_dir(home) else {
        return out;
    };
    for entry in rd.flatten() {
        if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix(prefix) {
            if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(n) = rest.parse::<u32>() {
                    out.push((n, name));
                }
            }
        }
    }
    out.sort_by_key(|(n, _)| *n);
    out
}

/// 某个客户端的全部实例：全局一项 + 智码各实例
pub fn discover_with_home(home: &Path, kind: CliKind) -> Vec<CliInstance> {
    let (global_config, global_guidance, prefix, config_file, guidance_file) = match kind {
        CliKind::ClaudeCode => (
            home.join(".claude.json"),
            home.join(".claude").join("CLAUDE.md"),
            ".claude-instance-",
            ".claude.json",
            "CLAUDE.md",
        ),
        CliKind::Codex => (
            home.join(".codex").join("config.toml"),
            home.join(".codex").join("AGENTS.md"),
            ".codex-instance-",
            "config.toml",
            "AGENTS.md",
        ),
    };
    let mut out = vec![CliInstance {
        kind,
        config_path: global_config,
        guidance_path: global_guidance,
        is_global: true,
        instance_number: None,
    }];
    for (n, dir) in scan_instance_dirs(home, prefix) {
        let base = home.join(&dir);
        out.push(CliInstance {
            kind,
            config_path: base.join(config_file),
            guidance_path: base.join(guidance_file),
            is_global: false,
            instance_number: Some(n),
        });
    }
    out
}

/// 某个客户端的全部实例（找不到家目录 → 空）
pub fn discover(kind: CliKind) -> Vec<CliInstance> {
    home_dir()
        .map(|h| discover_with_home(&h, kind))
        .unwrap_or_default()
}

/// 按前端传回的配置路径找回实例。🔴 只接受扫描出来的路径：命令层据此拒绝任意路径写入
pub fn find_instance_with_home(home: &Path, kind: CliKind, config_path: &str) -> Option<CliInstance> {
    discover_with_home(home, kind)
        .into_iter()
        .find(|i| i.config_path.to_string_lossy() == config_path)
}

pub fn find_instance(kind: CliKind, config_path: &str) -> Option<CliInstance> {
    find_instance_with_home(&home_dir()?, kind, config_path)
}

/// 实例里本应用条目的现状
pub fn cli_entry_status(inst: &CliInstance, name: &str) -> Result<EntryStatus, String> {
    match inst.kind {
        CliKind::ClaudeCode => json_entry_status(&inst.config_path, name),
        CliKind::Codex => codex_entry_status(&inst.config_path, name),
    }
}

/// 把条目写进实例的连接配置，返回 `(是否新建了文件, 是否已有同名条目)`
pub fn install_cli(
    inst: &CliInstance,
    name: &str,
    command: &str,
    args: &[String],
) -> Result<(bool, bool), String> {
    match inst.kind {
        CliKind::ClaudeCode => install_entry_at(
            &inst.config_path,
            name,
            serde_json::json!({ "command": command, "args": args }),
        ),
        CliKind::Codex => install_codex_at(&inst.config_path, name, command, args),
    }
}

/// 从实例的连接配置里删掉条目，返回是否真删了
pub fn remove_cli(inst: &CliInstance, name: &str) -> Result<bool, String> {
    match inst.kind {
        CliKind::ClaudeCode => remove_entry_at(&inst.config_path, name),
        CliKind::Codex => remove_codex_at(&inst.config_path, name),
    }
}

// ─── 启动时修正失效的 sidecar 路径 ─────────────────────────────────

/// 修正了哪个文件里的 sidecar 路径（启动提示里列出来）
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandRepair {
    /// 客户端：claude_code / codex / claude_desktop / cursor
    pub client: String,
    pub config_path: String,
    pub instance_number: Option<u32>,
}

/// 条目里的 sidecar 路径已经不存在（重装到别的目录、绿色版挪了位置）时，改成当前这份。
/// 🔴 只在**旧路径确实不存在**时才改：路径还在说明用户就是要用那一份（比如另一个知识库实例），不动它。
/// 也只改 command —— 参数（--db-path / --writable）与用户自加的键都不碰。
fn needs_repair(st: &EntryStatus, current: &Path) -> bool {
    match st.command.as_deref() {
        Some(old) if !old.is_empty() => {
            Path::new(old) != current && !Path::new(old).exists() && current.exists()
        }
        _ => false,
    }
}

/// 检查并修正所有已接入的客户端（Claude Code / Codex 各实例 + Claude Desktop + Cursor）。
/// 单个文件出错只记日志、不影响别的文件。
pub fn repair_commands_with_home(home: &Path, name: &str, sidecar: &Path) -> Vec<CommandRepair> {
    let mut out = Vec::new();
    let current = sidecar.to_string_lossy().into_owned();
    for kind in [CliKind::ClaudeCode, CliKind::Codex] {
        for inst in discover_with_home(home, kind) {
            let st = match cli_entry_status(&inst, name) {
                Ok(st) => st,
                Err(e) => {
                    log::warn!("[mcp] 检查 {} 失败：{e}", inst.config_path.display());
                    continue;
                }
            };
            if !needs_repair(&st, sidecar) {
                continue;
            }
            let res = match kind {
                CliKind::ClaudeCode => set_json_command(&inst.config_path, name, &current),
                CliKind::Codex => set_codex_command(&inst.config_path, name, &current),
            };
            match res {
                Ok(true) => out.push(CommandRepair {
                    client: match kind {
                        CliKind::ClaudeCode => "claude_code".into(),
                        CliKind::Codex => "codex".into(),
                    },
                    config_path: inst.config_path.to_string_lossy().into_owned(),
                    instance_number: inst.instance_number,
                }),
                Ok(false) => {}
                Err(e) => log::warn!("[mcp] 修正 {} 失败：{e}", inst.config_path.display()),
            }
        }
    }
    out
}

/// [`repair_commands_with_home`] + Claude Desktop / Cursor（这两家各只有一份配置）
pub fn repair_commands(name: &str, sidecar: &Path) -> Vec<CommandRepair> {
    let mut out = home_dir()
        .map(|h| repair_commands_with_home(&h, name, sidecar))
        .unwrap_or_default();
    let current = sidecar.to_string_lossy().into_owned();
    for (client, path) in [
        ("claude_desktop", locate_claude_desktop_config()),
        ("cursor", locate_cursor_config()),
    ] {
        let Some(path) = path else { continue };
        let Ok(st) = json_entry_status(&path, name) else { continue };
        if !needs_repair(&st, sidecar) {
            continue;
        }
        match set_json_command(&path, name, &current) {
            Ok(true) => out.push(CommandRepair {
                client: client.into(),
                config_path: path.to_string_lossy().into_owned(),
                instance_number: None,
            }),
            Ok(false) => {}
            Err(e) => log::warn!("[mcp] 修正 {} 失败：{e}", path.display()),
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    pub(crate) fn temp_dir() -> PathBuf {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("kb_mcp_client_cfg_{}_{}", std::process::id(), n));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fresh(cmd: &str) -> JsonValue {
        serde_json::json!({ "command": cmd, "args": ["--db-path", "x.db"] })
    }

    /// 目录里除了目标文件，还有哪些文件名（用来断言备份 / 临时文件）
    fn siblings(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn args(writable: bool) -> Vec<String> {
        let mut a = vec!["--db-path".to_string(), "x.db".to_string()];
        if writable {
            a.push("--writable".into());
        }
        a
    }

    #[test]
    fn dsh_install_status_remove_keeps_user_patches() {
        let dir = temp_dir();
        let p = dir.join(".dsh").join("cordis.patch.yml");
        // 新建
        let (created, overwritten) =
            install_dsh_at(&p, "knowledge-base", "C:\\kb\\kb-mcp.exe", &["--db-path", "x.db"])
                .unwrap();
        assert!(created && !overwritten);
        assert_eq!(dsh_status_at(&p, "knowledge-base").unwrap(), (true, false));
        // 用户自己的补丁 + 更新为可写
        let user = "# 用户自己的\n- set:\n    foo: 1\n";
        let text = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, format!("{user}{text}")).unwrap();
        let (created, overwritten) = install_dsh_at(
            &p,
            "knowledge-base",
            "C:\\kb\\kb-mcp.exe",
            &["--db-path", "x.db", "--writable"],
        )
        .unwrap();
        assert!(!created && overwritten);
        assert_eq!(dsh_status_at(&p, "knowledge-base").unwrap(), (true, true));
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains("args: ['--db-path', 'x.db', '--writable']"));
        assert_eq!(text.matches("id: mcp-knowledge-base").count(), 1);
        // 移除后只剩用户的
        assert!(remove_dsh_at(&p, "knowledge-base").unwrap());
        assert!(!remove_dsh_at(&p, "knowledge-base").unwrap());
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with(user));
        assert!(!text.contains("knowledge-base"));
        assert_eq!(dsh_status_at(&p, "knowledge-base").unwrap(), (false, false));
    }

    #[test]
    fn install_creates_new_file() {
        let dir = temp_dir();
        let p = dir.join("sub").join("mcp.json");
        let (created, overwritten) = install_entry_at(&p, "knowledge-base", fresh("kb")).unwrap();
        assert!(created && !overwritten);
        let v: JsonValue = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["knowledge-base"]["command"], "kb");
    }

    #[test]
    fn unparsable_file_is_not_written() {
        let dir = temp_dir();
        let p = dir.join(".claude.json");
        let bad = "{\"oauthAccount\": {\"x\": 1}, broken";
        std::fs::write(&p, bad).unwrap();
        assert!(install_entry_at(&p, "knowledge-base", fresh("kb")).is_err());
        assert!(remove_entry_at(&p, "knowledge-base").is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), bad);
        assert_eq!(siblings(&dir), vec![".claude.json"]);
    }

    #[test]
    fn non_object_structure_is_refused() {
        let dir = temp_dir();
        for content in ["[1, 2]", "{\"mcpServers\": \"oops\"}", "{\"mcpServers\": []}"] {
            let p = dir.join("c.json");
            std::fs::write(&p, content).unwrap();
            let err = install_entry_at(&p, "knowledge-base", fresh("kb")).unwrap_err();
            assert!(err.contains("不是 JSON 对象"), "{err}");
            assert_eq!(std::fs::read_to_string(&p).unwrap(), content);
        }
    }

    #[test]
    fn merge_keeps_user_keys_env_and_order() {
        let dir = temp_dir();
        let p = dir.join(".claude.json");
        std::fs::write(
            &p,
            r#"{
  "zeta": 1,
  "mcpServers": {
    "other": {"command": "o"},
    "knowledge-base": {
      "timeout": 30,
      "command": "old",
      "env": {"FOO": "bar"},
      "url": "http://x",
      "headers": {"a": "b"},
      "type": "http"
    },
    "last": {"command": "l"}
  },
  "alpha": 2
}"#,
        )
        .unwrap();
        let (created, overwritten) = install_entry_at(&p, "knowledge-base", fresh("new")).unwrap();
        assert!(!created && overwritten);

        let v: JsonValue = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let root_keys: Vec<_> = v.as_object().unwrap().keys().cloned().collect();
        assert_eq!(root_keys, ["zeta", "mcpServers", "alpha"]);
        let server_keys: Vec<_> = v["mcpServers"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(server_keys, ["other", "knowledge-base", "last"]);

        let kb = v["mcpServers"]["knowledge-base"].as_object().unwrap();
        let kb_keys: Vec<_> = kb.keys().cloned().collect();
        assert_eq!(kb_keys, ["timeout", "command", "env", "args"]);
        assert_eq!(kb["command"], "new");
        assert_eq!(kb["env"]["FOO"], "bar");
    }

    #[test]
    fn stdio_type_is_kept() {
        let dir = temp_dir();
        let p = dir.join("c.json");
        std::fs::write(&p, r#"{"mcpServers":{"knowledge-base":{"type":"stdio","command":"a"}}}"#)
            .unwrap();
        install_entry_at(&p, "knowledge-base", fresh("b")).unwrap();
        let v: JsonValue = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["knowledge-base"]["type"], "stdio");
    }

    #[test]
    fn orig_backup_is_kept_and_no_tmp_left() {
        let dir = temp_dir();
        let p = dir.join("c.json");
        let original = r#"{"mine": true}"#;
        std::fs::write(&p, original).unwrap();

        install_entry_at(&p, "knowledge-base", fresh("one")).unwrap();
        let after_first = std::fs::read_to_string(&p).unwrap();
        install_entry_at(&p, "knowledge-base", fresh("two")).unwrap();

        assert_eq!(std::fs::read_to_string(dir.join("c.json.kb.orig")).unwrap(), original);
        assert_eq!(std::fs::read_to_string(dir.join("c.json.kb.bak")).unwrap(), after_first);
        assert_eq!(siblings(&dir), vec!["c.json", "c.json.kb.bak", "c.json.kb.orig"]);
    }

    #[test]
    fn remove_keeps_sibling_order_and_other_build_entry() {
        let dir = temp_dir();
        let p = dir.join("c.json");
        std::fs::write(
            &p,
            r#"{"mcpServers":{"a":{},"knowledge-base":{},"b":{},"c":{}}}"#,
        )
        .unwrap();
        install_entry_at(&p, "knowledge-base-dev", fresh("dev")).unwrap();

        assert!(remove_entry_at(&p, "knowledge-base-dev").unwrap());
        let v: JsonValue = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let keys: Vec<_> = v["mcpServers"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["a", "knowledge-base", "b", "c"]);

        assert!(remove_entry_at(&p, "knowledge-base").unwrap());
        let v: JsonValue = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        let keys: Vec<_> = v["mcpServers"].as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["a", "b", "c"]);
    }

    #[test]
    fn remove_missing_file_or_entry_does_not_write() {
        let dir = temp_dir();
        let p = dir.join("c.json");
        assert!(!remove_entry_at(&p, "knowledge-base").unwrap());
        assert!(!p.exists());
        std::fs::write(&p, r#"{"mcpServers":{"x":{}}}"#).unwrap();
        assert!(!remove_entry_at(&p, "knowledge-base").unwrap());
        assert_eq!(siblings(&dir), vec!["c.json"]);
    }

    #[test]
    fn bom_and_empty_file_are_accepted() {
        let dir = temp_dir();
        let p = dir.join("c.json");
        std::fs::write(&p, "").unwrap();
        let (created, _) = install_entry_at(&p, "knowledge-base", fresh("a")).unwrap();
        assert!(!created);
        let q = dir.join("d.json");
        std::fs::write(&q, "\u{feff}{\"keep\": 1}").unwrap();
        install_entry_at(&q, "knowledge-base", fresh("a")).unwrap();
        let v: JsonValue = serde_json::from_str(&std::fs::read_to_string(&q).unwrap()).unwrap();
        assert_eq!(v["keep"], 1);
    }

    #[test]
    fn json_status_reads_command_and_writable() {
        let dir = temp_dir();
        let p = dir.join("c.json");
        assert_eq!(json_entry_status(&p, "knowledge-base").unwrap(), EntryStatus::default());
        install_entry_at(
            &p,
            "knowledge-base",
            serde_json::json!({ "command": "kb", "args": args(true) }),
        )
        .unwrap();
        let st = json_entry_status(&p, "knowledge-base").unwrap();
        assert!(st.config_exists && st.installed && st.writable);
        assert_eq!(st.command.as_deref(), Some("kb"));
    }

    // ─── Codex ───

    #[test]
    fn codex_install_keeps_comments_and_user_keys() {
        let dir = temp_dir();
        let p = dir.join("config.toml");
        let user = "# 我的 Codex 配置\nmodel = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"o\"\n\n\
                    [mcp_servers.knowledge-base]\ncommand = \"old\"\nurl = \"http://x\"\nstartup_timeout_sec = 30\n\n\
                    [mcp_servers.knowledge-base.env]\nFOO = \"bar\"\n";
        std::fs::write(&p, user).unwrap();
        let (created, overwritten) =
            install_codex_at(&p, "knowledge-base", "C:\\kb\\kb-mcp.exe", &args(true)).unwrap();
        assert!(!created && overwritten);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("# 我的 Codex 配置\nmodel = \"gpt-5\""), "{text}");
        assert!(text.contains("[mcp_servers.other]"));
        assert!(text.contains("startup_timeout_sec = 30"));
        assert!(text.contains("FOO = \"bar\""));
        assert!(!text.contains("url ="));
        let st = codex_entry_status(&p, "knowledge-base").unwrap();
        assert!(st.installed && st.writable);
        assert_eq!(st.command.as_deref(), Some("C:\\kb\\kb-mcp.exe"));
        assert!(dir.join("config.toml.kb.orig").exists());
    }

    #[test]
    fn codex_new_file_and_remove() {
        let dir = temp_dir();
        let p = dir.join(".codex").join("config.toml");
        let (created, overwritten) =
            install_codex_at(&p, "knowledge-base", "kb", &args(false)).unwrap();
        assert!(created && !overwritten);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("[mcp_servers]\n"), "不该单独输出空的 [mcp_servers]：{text}");
        let doc: toml_edit::DocumentMut = text.parse().unwrap();
        assert_eq!(doc["mcp_servers"]["knowledge-base"]["command"].as_str(), Some("kb"));
        assert!(!codex_entry_status(&p, "knowledge-base").unwrap().writable);

        assert!(remove_codex_at(&p, "knowledge-base").unwrap());
        assert!(!remove_codex_at(&p, "knowledge-base").unwrap());
        assert!(!codex_entry_status(&p, "knowledge-base").unwrap().installed);
    }

    #[test]
    fn codex_bad_toml_is_not_written() {
        let dir = temp_dir();
        let p = dir.join("config.toml");
        let bad = "model = \"x\"\n[mcp_servers\n";
        std::fs::write(&p, bad).unwrap();
        assert!(install_codex_at(&p, "knowledge-base", "kb", &args(false)).is_err());
        assert!(remove_codex_at(&p, "knowledge-base").is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), bad);
        let q = dir.join("q.toml");
        std::fs::write(&q, "mcp_servers = 1\n").unwrap();
        let err = install_codex_at(&q, "knowledge-base", "kb", &args(false)).unwrap_err();
        assert!(err.contains("不是表"), "{err}");
    }

    // ─── 多实例 ───

    #[test]
    fn discover_lists_global_then_instances_sorted() {
        let home = temp_dir();
        for d in [
            ".claude-instance-10",
            ".claude-instance-2",
            ".claude-dev-instance-3",
            ".claude-instance-x",
            ".codex-instance-1",
        ] {
            std::fs::create_dir_all(home.join(d)).unwrap();
        }
        // 同名文件不算实例目录
        std::fs::write(home.join(".claude-instance-7"), "").unwrap();

        let claude = discover_with_home(&home, CliKind::ClaudeCode);
        let nums: Vec<_> = claude.iter().map(|i| i.instance_number).collect();
        assert_eq!(nums, [None, Some(2), Some(10)]);
        assert!(claude[0].is_global);
        assert_eq!(claude[0].config_path, home.join(".claude.json"));
        assert_eq!(claude[0].guidance_path, home.join(".claude").join("CLAUDE.md"));
        assert_eq!(claude[1].config_path, home.join(".claude-instance-2").join(".claude.json"));
        assert_eq!(claude[1].guidance_path, home.join(".claude-instance-2").join("CLAUDE.md"));

        let codex = discover_with_home(&home, CliKind::Codex);
        assert_eq!(codex.len(), 2);
        assert_eq!(codex[0].config_path, home.join(".codex").join("config.toml"));
        assert_eq!(codex[1].guidance_path, home.join(".codex-instance-1").join("AGENTS.md"));
    }

    #[test]
    fn find_instance_rejects_unknown_paths() {
        let home = temp_dir();
        std::fs::create_dir_all(home.join(".claude-instance-2")).unwrap();
        let p = home.join(".claude-instance-2").join(".claude.json");
        let found = find_instance_with_home(&home, CliKind::ClaudeCode, &p.to_string_lossy());
        assert_eq!(found.and_then(|i| i.instance_number), Some(2));
        let evil = home.join("elsewhere.json");
        assert!(find_instance_with_home(&home, CliKind::ClaudeCode, &evil.to_string_lossy()).is_none());
        // 类型对不上也不认
        assert!(find_instance_with_home(&home, CliKind::Codex, &p.to_string_lossy()).is_none());
    }

    #[test]
    fn repair_only_when_old_command_is_gone() {
        let home = temp_dir();
        let sidecar = home.join("new").join("kb-mcp.exe");
        std::fs::create_dir_all(sidecar.parent().unwrap()).unwrap();
        std::fs::write(&sidecar, "").unwrap();
        let still_there = home.join("other-kb-mcp.exe");
        std::fs::write(&still_there, "").unwrap();

        // 全局：旧路径已不存在 → 修
        let global = home.join(".claude.json");
        install_entry_at(
            &global,
            "knowledge-base",
            serde_json::json!({ "command": home.join("gone").join("kb-mcp.exe").to_string_lossy(), "args": args(true), "env": {"A": "1"} }),
        )
        .unwrap();
        // 实例 2：旧路径还在 → 不动
        std::fs::create_dir_all(home.join(".claude-instance-2")).unwrap();
        let inst = home.join(".claude-instance-2").join(".claude.json");
        install_entry_at(
            &inst,
            "knowledge-base",
            serde_json::json!({ "command": still_there.to_string_lossy(), "args": args(false) }),
        )
        .unwrap();
        // Codex：旧路径不存在 → 修
        let codex = home.join(".codex").join("config.toml");
        install_codex_at(&codex, "knowledge-base", "D:\\gone\\kb-mcp.exe", &args(false)).unwrap();

        let fixed = repair_commands_with_home(&home, "knowledge-base", &sidecar);
        let clients: Vec<_> = fixed.iter().map(|r| r.client.as_str()).collect();
        assert_eq!(clients, ["claude_code", "codex"]);

        let st = json_entry_status(&global, "knowledge-base").unwrap();
        assert_eq!(st.command.as_deref(), Some(sidecar.to_string_lossy().as_ref()));
        assert!(st.writable, "参数不能被改掉");
        let v: JsonValue = serde_json::from_str(&std::fs::read_to_string(&global).unwrap()).unwrap();
        assert_eq!(v["mcpServers"]["knowledge-base"]["env"]["A"], "1");
        let st = json_entry_status(&inst, "knowledge-base").unwrap();
        assert_eq!(st.command.as_deref(), Some(still_there.to_string_lossy().as_ref()));
        // 再跑一遍不再有改动
        assert!(repair_commands_with_home(&home, "knowledge-base", &sidecar).is_empty());
    }
}
