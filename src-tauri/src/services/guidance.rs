//! 规则层：往 Claude Code 的 `CLAUDE.md` / Codex 的 `AGENTS.md` 写一段知识库使用规则（托管区）。
//!
//! 接入分两层：连接层（`.claude.json` / `config.toml` 里的 MCP 条目，见
//! [`crate::services::client_integration`]）告诉客户端「有个知识库 MCP」；规则层告诉 AI「什么时候该用它」。
//!
//! ## 托管区
//!
//! 规则用一对标记圈起来，写盘时只替换标记之间，用户在同一文件里写的其它内容一个字不动：
//! ```text
//! <!-- KNOWLEDGE-BASE:GUIDANCE:BEGIN v1 -->
//! ...
//! <!-- KNOWLEDGE-BASE:GUIDANCE:END -->
//! ```
//! 开发版用 `KNOWLEDGE-BASE-DEV`，与正式版各管各的（条目名也分开，见 `client_entry_name`）。
//!
//! ## 为什么 Claude Code 只写几行
//!
//! 完整准则随 MCP 连接下发（服务说明，见 `kb_core::server_instructions`），Claude Code 每次对话都会注入；
//! `CLAUDE.md` 也是每次对话都加载，再写一遍完整准则就是每个对话重复付一份 token。所以只写「该用知识库」与指针。
//! Codex 不一定展示服务说明，写全（准则正文与服务说明同一个源文件）。
//!
//! ## 自动更新
//!
//! 判断过期不靠版本号，而是**整块逐字比对**当前模板：改了正文忘了升版本号也照样能发现。
//! 启动时列出「连接配置里还接着知识库」且托管区过期的实例，弹窗问用户「全部更新 / 稍后」，
//! 不静默改写；没接入的一律不提（见 [`outdated_with_home`] / [`signature`]）。

use std::path::Path;

use serde::Serialize;

use crate::services::client_integration::{
    self, client_entry_name, read_text, write_with_backup, CliInstance, CliKind,
};

/// 托管区版本号：模板有实质变化时 +1。只写进标记给人看（排查时知道是哪一版写的），
/// 判断要不要更新用的是整块比对（[`detect_state`]）。
pub const GUIDANCE_VERSION: u32 = 1;

/// 托管区起始标记前缀（实际写入时后接 ` v<N> -->`）。只匹配前缀，所以旧版本的块也能定位替换。
/// 正式版前缀不是开发版前缀的前缀（`BASE:` 与 `BASE-DEV:` 在第 20 个字符就分开了），两者互不误认。
fn block_begin() -> &'static str {
    if cfg!(debug_assertions) {
        "<!-- KNOWLEDGE-BASE-DEV:GUIDANCE:BEGIN"
    } else {
        "<!-- KNOWLEDGE-BASE:GUIDANCE:BEGIN"
    }
}

fn block_end() -> &'static str {
    if cfg!(debug_assertions) {
        "<!-- KNOWLEDGE-BASE-DEV:GUIDANCE:END -->"
    } else {
        "<!-- KNOWLEDGE-BASE:GUIDANCE:END -->"
    }
}

/// 3.9.5 之前设置页让用户手动复制的那份长模板（约 145 行、不带标记）的首尾两行。
/// 检测到它时提示「发现旧版规则」，用户确认后整段换成新的托管区（[`merge`] 只替换首尾之间）。
const LEGACY_HEAD: &str = "# 知识库助手 (kb-mcp)";
const LEGACY_TAIL: &str = "> 上面的偏好可以按你的实际习惯改。";

/// 规则文件的现状（前端据此显示状态与按钮）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GuidanceState {
    /// 文件不存在（写入时新建）
    Missing,
    /// 文件在，但没有本应用的托管区（写入时追加到末尾）
    NoBlock,
    /// 有托管区且与当前模板一致
    UpToDate,
    /// 有托管区但内容不是当前模板（旧版本，或被手改过）
    Outdated,
    /// 没有托管区，但有以前手动复制进来的旧版长模板
    Legacy,
}

/// 写进托管区的规则正文（不含首尾标记）
pub fn body(kind: CliKind) -> String {
    let entry = client_entry_name();
    let title = "## 知识库（由「知识库」应用写入，勿手改本区块内部）";
    match kind {
        CliKind::ClaudeCode => format!(
            "{title}\n\n\
             - 用户问到自己的笔记、资料、想法、待办时，先用知识库的 MCP 工具（`mcp__{entry}__*`）搜索再回答，不要凭印象编。\n\
             - 完整使用准则随 MCP 连接自动下发（服务说明），这里不重复。"
        ),
        CliKind::Codex => format!(
            "{title}\n\n\
             你已接入用户本地知识库的 MCP 服务（服务名 `{entry}`），使用准则：\n\n{}",
            kb_core::usage_rules()
        ),
    }
}

/// 套上带版本号的首尾标记
fn wrap(body: &str) -> String {
    format!(
        "{} v{} -->\n{}\n{}",
        block_begin(),
        GUIDANCE_VERSION,
        body.trim(),
        block_end()
    )
}

/// 完整托管区（含标记）：设置页「手动复制」给的就是它，粘贴进去以后也能被识别、自动更新
pub fn wrapped_body(kind: CliKind) -> String {
    wrap(&body(kind))
}

/// 现有文本里托管区的 `[起, 止)` 字节区间（含首尾标记）
fn find_block(text: &str) -> Option<(usize, usize)> {
    let start = text.find(block_begin())?;
    let after = start + block_begin().len();
    let end_rel = text[after..].find(block_end())?;
    Some((start, after + end_rel + block_end().len()))
}

/// 旧版长模板的 `[起, 止)` 字节区间。首尾两行都在、且顺序对才算 —— 只剩开头说明被用户改过，不敢整段替换
fn legacy_range(text: &str) -> Option<(usize, usize)> {
    let start = text.find(LEGACY_HEAD)?;
    let tail_rel = text[start..].find(LEGACY_TAIL)?;
    Some((start, start + tail_rel + LEGACY_TAIL.len()))
}

/// 文件是 CRLF 换行时，新写的块也用 CRLF，不在一个文件里混两种换行
fn match_eol(existing: &str, block: String) -> String {
    if existing.contains("\r\n") {
        block.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        block
    }
}

/// 把托管区合并进现有内容：
/// - 已有托管区 → 只替换标记之间（含标记），前后文原样保留；
/// - 有旧版长模板 → 整段换成托管区（调用方先经用户确认）；
/// - 都没有 → 追加到末尾，空一行分隔；空文件直接就是托管区。
pub fn merge(existing: &str, kind: CliKind) -> String {
    let block = match_eol(existing, wrapped_body(kind));
    if let Some((s, e)) = find_block(existing).or_else(|| legacy_range(existing)) {
        return format!("{}{}{}", &existing[..s], block, &existing[e..]);
    }
    if existing.trim().is_empty() {
        let nl = if existing.contains("\r\n") { "\r\n" } else { "\n" };
        return format!("{block}{nl}");
    }
    let nl = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    let sep = if existing.ends_with(nl) { nl.to_string() } else { format!("{nl}{nl}") };
    format!("{existing}{sep}{block}{nl}")
}

/// 删掉托管区（连同它前面多出来的空行），没有托管区 → `None`
pub fn strip(existing: &str) -> Option<String> {
    let (s, e) = find_block(existing)?;
    let head = existing[..s].trim_end_matches(['\r', '\n']);
    let tail = existing[e..].trim_start_matches(['\r', '\n']);
    let nl = if existing.contains("\r\n") { "\r\n" } else { "\n" };
    Some(match (head.is_empty(), tail.is_empty()) {
        (true, true) => String::new(),
        (true, false) => tail.to_string(),
        (false, true) => format!("{head}{nl}"),
        (false, false) => format!("{head}{nl}{nl}{tail}"),
    })
}

/// 判断规则文件现状。整块与当前模板逐字比对（忽略换行风格）
pub fn detect_state(existing: Option<&str>, kind: CliKind) -> GuidanceState {
    let Some(text) = existing else {
        return GuidanceState::Missing;
    };
    match find_block(text) {
        Some((s, e)) => {
            if text[s..e].replace("\r\n", "\n") == wrapped_body(kind) {
                GuidanceState::UpToDate
            } else {
                GuidanceState::Outdated
            }
        }
        None if legacy_range(text).is_some() => GuidanceState::Legacy,
        None => GuidanceState::NoBlock,
    }
}

/// 读规则文件：不存在 → `None`
pub fn read_guidance(path: &Path) -> Result<Option<String>, String> {
    let (exists, text) = read_text(path)?;
    Ok(exists.then_some(text))
}

/// 写入 / 更新托管区（备份 + 原子写）。内容没变就不写，免得每次都多一份 .kb.bak
pub fn apply(path: &Path, kind: CliKind) -> Result<(), String> {
    let existing = read_guidance(path)?.unwrap_or_default();
    let next = merge(&existing, kind);
    if next == existing {
        return Ok(());
    }
    write_with_backup(path, &next).map_err(|e| format!("写入 {} 失败: {e}", path.display()))
}

/// 删掉托管区，返回是否真删了；文件不存在 / 没有托管区 → `false`，不写。
/// 删完只剩空白 → 把文件也删掉（多半是接入时新建的，空文件与没有一样），删前照样留 .kb.bak
pub fn remove(path: &Path) -> Result<bool, String> {
    let Some(existing) = read_guidance(path)? else {
        return Ok(false);
    };
    match strip(&existing) {
        Some(next) if next.trim().is_empty() => {
            // 先写成空（顺带留备份），再删文件
            write_with_backup(path, "")
                .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
            std::fs::remove_file(path)
                .map_err(|e| format!("删除 {} 失败: {e}", path.display()))?;
            Ok(true)
        }
        Some(next) => {
            write_with_backup(path, &next)
                .map_err(|e| format!("写入 {} 失败: {e}", path.display()))?;
            Ok(true)
        }
        None => Ok(false),
    }
}

// ─── 启动时的更新提示 ────────────────────────────────────────────
//
// 启动时不直接改写，而是列出过期的实例弹窗问「全部更新 / 稍后」（与 reeve / 智码同款）。
// 「稍后」记下当前规则的签名，同一版规则不再打扰；规则再变（签名变）才重新问。

/// 规则过期、等用户确认更新的一个实例
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuidanceOutdated {
    pub kind: CliKind,
    /// 前端确认后拿它调 `mcp_apply_cli_guidance`（只认扫描出来的实例）
    pub config_path: String,
    pub guidance_path: String,
    pub is_global: bool,
    pub instance_number: Option<u32>,
}

/// 当前规则的签名：版本号 + 两家模板正文的指纹。「稍后」记下它，改了正文（哪怕忘了升版本号）也会重新提示
pub fn signature() -> String {
    let both = format!("{}\n{}", wrapped_body(CliKind::ClaudeCode), wrapped_body(CliKind::Codex));
    let hex = crate::services::hash::sha256_hex(&both);
    format!("v{GUIDANCE_VERSION}-{}", &hex[..16])
}

/// 列出**还接着知识库**、且托管区已过期（[`GuidanceState::Outdated`]）的实例：
/// - 没接入 / 已取消接入的不列 —— 催一个不用知识库的客户端更新规则属于骚扰；
/// - 没有托管区（`NoBlock` / `Missing`）不列：归设置页每行的「规则」入口引导；
/// - 旧版长模板（`Legacy`）不列：块外内容要用户看过对比才动。
///
/// 单个文件读不了只记日志、跳过。
pub fn outdated_with_home(home: &Path) -> Vec<GuidanceOutdated> {
    let name = client_entry_name();
    let mut out = Vec::new();
    for kind in [CliKind::ClaudeCode, CliKind::Codex] {
        for inst in client_integration::discover_with_home(home, kind) {
            match is_connected_and_outdated(&inst, name) {
                Ok(true) => out.push(GuidanceOutdated {
                    kind,
                    config_path: inst.config_path.to_string_lossy().into_owned(),
                    guidance_path: inst.guidance_path.to_string_lossy().into_owned(),
                    is_global: inst.is_global,
                    instance_number: inst.instance_number,
                }),
                Ok(false) => {}
                Err(e) => log::warn!("[mcp] 检查 {} 的规则失败：{e}", inst.guidance_path.display()),
            }
        }
    }
    out
}

fn is_connected_and_outdated(inst: &CliInstance, name: &str) -> Result<bool, String> {
    if !client_integration::cli_entry_status(inst, name)?.installed {
        return Ok(false);
    }
    let current = read_guidance(&inst.guidance_path)?;
    Ok(detect_state(current.as_deref(), inst.kind) == GuidanceState::Outdated)
}

pub fn outdated() -> Vec<GuidanceOutdated> {
    client_integration::home_dir()
        .map(|h| outdated_with_home(&h))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::client_integration::tests::temp_dir;

    const K: CliKind = CliKind::ClaudeCode;

    #[test]
    fn missing_no_block_and_up_to_date() {
        assert_eq!(detect_state(None, K), GuidanceState::Missing);
        assert_eq!(detect_state(Some("# 我的规则\n随便写点"), K), GuidanceState::NoBlock);
        let merged = merge("# 我的规则\n", K);
        assert_eq!(detect_state(Some(&merged), K), GuidanceState::UpToDate);
        // 另一种客户端的模板不同
        assert_eq!(detect_state(Some(&merged), CliKind::Codex), GuidanceState::Outdated);
    }

    #[test]
    fn merge_keeps_user_content_and_replaces_only_block() {
        let user_head = "# 用户自己的\n保留我\n";
        let first = merge(user_head, K);
        assert!(first.starts_with(user_head));
        assert!(first.ends_with(&format!("{}\n", block_end())));
        // 用户在块后面又写了东西；旧版本的块 + 被手改过的正文
        let old = first.replace(&format!(" v{GUIDANCE_VERSION} -->"), " v0 -->").replace("不要凭印象编", "随便");
        let with_tail = format!("{old}\n## 块后面的\n也保留\n");
        assert_eq!(detect_state(Some(&with_tail), K), GuidanceState::Outdated);
        let next = merge(&with_tail, K);
        assert!(next.starts_with(user_head));
        assert!(next.ends_with("## 块后面的\n也保留\n"));
        assert_eq!(next.matches(block_begin()).count(), 1);
        assert_eq!(detect_state(Some(&next), K), GuidanceState::UpToDate);
        // 再合并一次不变（幂等）
        assert_eq!(merge(&next, K), next);
    }

    #[test]
    fn crlf_file_stays_crlf() {
        let user = "# 我的\r\n规则\r\n";
        let merged = merge(user, K);
        assert!(!merged.replace("\r\n", "").contains('\n'), "不该混入 LF");
        assert_eq!(detect_state(Some(&merged), K), GuidanceState::UpToDate);
        assert_eq!(strip(&merged).unwrap(), "# 我的\r\n规则\r\n");
    }

    #[test]
    fn strip_restores_user_content() {
        let user = "# 我的\n规则\n";
        assert_eq!(strip(&merge(user, K)).unwrap(), user);
        assert_eq!(strip(&merge("", K)).unwrap(), "");
        let tail = format!("{}\n\n## 后面的\n", merge("", K).trim_end());
        assert_eq!(strip(&tail).unwrap(), "## 后面的\n");
        assert!(strip("没有块").is_none());
    }

    #[test]
    fn legacy_template_is_detected_and_replaced_in_place() {
        let legacy = format!(
            "# 我自己的\n\n{LEGACY_HEAD}\n\n很长的旧模板……\n\n{LEGACY_TAIL}\n\n## 我后面的\n"
        );
        assert_eq!(detect_state(Some(&legacy), K), GuidanceState::Legacy);
        let next = merge(&legacy, K);
        assert!(next.starts_with("# 我自己的\n\n"));
        assert!(next.ends_with("\n\n## 我后面的\n"));
        assert!(!next.contains("很长的旧模板"));
        assert_eq!(detect_state(Some(&next), K), GuidanceState::UpToDate);
        // 尾巴被改掉的旧模板不敢整段替换，按「没有托管区」追加
        let edited = format!("{LEGACY_HEAD}\n改过了\n");
        assert_eq!(detect_state(Some(&edited), K), GuidanceState::NoBlock);
    }

    #[test]
    fn codex_body_embeds_full_rules_claude_does_not() {
        assert!(body(CliKind::Codex).contains(kb_core::usage_rules()));
        assert!(!body(K).contains(kb_core::usage_rules()));
        assert!(body(K).contains(&format!("mcp__{}__", client_entry_name())));
        // Claude Code 的块要短：每次对话都加载
        assert!(body(K).lines().count() <= 6, "{}", body(K));
    }

    #[test]
    fn apply_and_remove_on_disk() {
        let dir = temp_dir();
        let p = dir.join(".claude").join("CLAUDE.md");
        apply(&p, K).unwrap();
        assert_eq!(detect_state(read_guidance(&p).unwrap().as_deref(), K), GuidanceState::UpToDate);
        // 没变化时不再写（不产生 .kb.bak）
        apply(&p, K).unwrap();
        assert!(!dir.join(".claude").join("CLAUDE.md.kb.bak").exists());
        assert!(remove(&p).unwrap());
        assert!(!remove(&p).unwrap());
        // 只剩我们那一段的文件，删完连文件一起删，备份还在
        assert!(!p.exists());
        assert!(dir.join(".claude").join("CLAUDE.md.kb.bak").exists());
        // 有用户内容的文件只删段落、不删文件
        std::fs::write(&p, "# 我的\n").unwrap();
        apply(&p, K).unwrap();
        assert!(remove(&p).unwrap());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "# 我的\n");
    }

    #[test]
    fn outdated_lists_only_connected_instances_and_writes_nothing() {
        let home = temp_dir();
        let name = client_entry_name();
        let outdated = merge("# 我的\n", K).replace(&format!(" v{GUIDANCE_VERSION} -->"), " v0 -->").replace("不要凭印象编", "旧文案");

        // 全局：接入了 + 规则过期 → 列出
        client_integration::install_entry_at(
            &home.join(".claude.json"),
            name,
            serde_json::json!({ "command": "kb", "args": [] }),
        )
        .unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude").join("CLAUDE.md"), &outdated).unwrap();
        // 实例 2：规则过期但没接入 → 不列
        let i2 = home.join(".claude-instance-2");
        std::fs::create_dir_all(&i2).unwrap();
        std::fs::write(i2.join("CLAUDE.md"), &outdated).unwrap();
        // 实例 3：接入了但没有托管区 → 不列
        let i3 = home.join(".claude-instance-3");
        std::fs::create_dir_all(&i3).unwrap();
        client_integration::install_entry_at(
            &i3.join(".claude.json"),
            name,
            serde_json::json!({ "command": "kb", "args": [] }),
        )
        .unwrap();
        std::fs::write(i3.join("CLAUDE.md"), "# 只有我的\n").unwrap();

        let list = outdated_with_home(&home);
        assert_eq!(list.len(), 1);
        assert!(list[0].is_global);
        assert_eq!(list[0].config_path, home.join(".claude.json").to_string_lossy());
        // 只列不写
        let g = home.join(".claude").join("CLAUDE.md");
        assert_eq!(std::fs::read_to_string(&g).unwrap(), outdated);
        assert_eq!(std::fs::read_to_string(i2.join("CLAUDE.md")).unwrap(), outdated);
        // 用户确认后更新，就不再列出
        apply(&g, K).unwrap();
        assert!(std::fs::read_to_string(&g).unwrap().starts_with("# 我的\n"));
        assert!(outdated_with_home(&home).is_empty());
    }

    #[test]
    fn signature_is_stable_and_versioned() {
        assert_eq!(signature(), signature());
        assert!(signature().starts_with(&format!("v{GUIDANCE_VERSION}-")));
        assert_eq!(signature().len(), format!("v{GUIDANCE_VERSION}-").len() + 16);
    }
}
