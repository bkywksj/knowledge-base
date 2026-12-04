//! T-S021 资产引用扫描器
//!
//! 扫描笔记 content 中的本地资产引用（markdown 图片/链接 + Obsidian wiki 嵌入），
//! 计算 sha256，upsert 到 `note_attachments` 表。同步流程靠这张表算"哪些 hash 该上传"。
//!
//! ## 引用模式
//! - markdown 图片：`![alt](path "title")`
//! - markdown 链接：`[text](path)` —— 仅当 path 看起来像本地资产（已知前缀）
//! - Obsidian wiki 嵌入：`![[file|width]]`
//!
//! ## 路径过滤
//! 只收"以已知资产前缀开头"的相对路径：
//! - `kb_assets/` / `dev-kb_assets/`（dev 实例前缀）
//! - `pdfs/` / `dev-pdfs/`
//! - `sources/` / `dev-sources/`
//! - `attachments/` / `dev-attachments/`
//!
//! 跳过：http(s):// 外链、`asset:` 协议、绝对路径、含 `..` 的路径（防穿越）。

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;

use crate::database::Database;
use crate::error::AppError;
use crate::services::hash::sha256_hex;

/// markdown 图片正则：`![alt](path "optional title")`
fn re_md_image() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r#"!\[([^\]]*)\]\(([^)\s]+)(?:\s+"[^"]*")?\)"#).unwrap()
    })
}

/// markdown 链接正则：`[text](path)` —— 注意要排除前导 `!`（图片）
fn re_md_link() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        // 反向断言：(?<!!) 不被 Rust regex 支持，改用普通 ([^!]|^) 前缀消歧
        // 但更简单：扫到 `![](...)` 时会先被 md_image 捕获；这里再扫一次会重复 →
        // 改在调用方对 (image, link) 两个集合做 dedup（按 raw_path）
        Regex::new(r#"\[([^\]]+)\]\(([^)\s]+)(?:\s+"[^"]*")?\)"#).unwrap()
    })
}

/// wiki 嵌入正则：`![[file]]` 或 `![[file|width]]`
fn re_wiki_embed() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"!\[\[([^\]\|]+?)(\|[^\]]*)?\]\]").unwrap())
}

/// `kb-asset://<相对路径>` 引用正则。
///
/// 前端 `TiptapEditor` 把所有本地资产（图片/视频/PDF…）的 `src` 统一改写成这个形式，通过
/// `tiptap-markdown` 的 `html: true` 原样存进 `.md` —— 实际上多数图片/视频在 `.md` 里就是
/// `<img src="kb-asset://kb_assets/images/1/x.png">` / `<video src="kb-asset://kb_assets/videos/...">`，
/// 而不是 markdown 的 `![](...)`。这条正则补上对它的识别（否则附件同步永远扫不到图片/视频）。
///
/// 捕获组 1 = 剥掉 `kb-asset://` 之后的部分（即相对 `data_dir` 的路径，如 `kb_assets/images/1/x.png`）。
/// 终止于空白 / 引号 / 反引号 / `)` / `]` / `>` / `#` / `?`（URL fragment/query 不属于路径）。
fn re_kb_asset() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"kb-asset://([^\s"'`)\]>#?]+)"#).unwrap())
}

/// HTML 属性里带引号的 `kb-asset://` 引用：`src="kb-asset://..."` / `src='kb-asset://...'`。
///
/// 为什么单独一条：视频节点（`VideoNode`）把 src 原样写进 `<video src="...">`，**不做
/// percent-encode**。文件名带空格 / 括号时（Windows 录屏、「视频 (1).mp4」很常见），
/// [`re_kb_asset`] 遇到空白 / `)` 就截断，得到的是不存在的半截路径 → 视频被静默跳过，
/// 永远不会上传到网盘，另一端拉下来也是空的。引号内的值边界是明确的，整段取即可。
///
/// 捕获组 1 / 2 = 双引号 / 单引号内、剥掉 `kb-asset://` 后的部分。
fn re_kb_asset_quoted() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(r#"=\s*(?:"kb-asset://([^"<>]+)"|'kb-asset://([^'<>]+)')"#).unwrap()
    })
}

/// 去掉 URL 里的 `#fragment` / `?query`（不属于文件路径）
fn strip_fragment_query(s: &str) -> &str {
    match s.find(['#', '?']) {
        Some(i) => &s[..i],
        None => s,
    }
}

/// 已知本地资产路径前缀（含 dev 前缀变体）
///
/// ⚠️ 必须与 `services::asset_path::KNOWN_ASSET_SEGMENTS` 保持同步。
/// 两者不一致的后果是**静默漏同步**：`asset_path` 认得的目录如果这里没有，
/// 该目录下的附件永远不会被扫进 manifest，跨端拉取后就是"文件缺失"。
/// `attachments/` 就曾因这个原因整目录漏同步（`services::attachment` 的落盘目录）。
pub(crate) const KNOWN_PREFIXES: &[&str] = &[
    "kb_assets/",
    "dev-kb_assets/",
    "pdfs/",
    "dev-pdfs/",
    "sources/",
    "dev-sources/",
    "attachments/",
    "dev-attachments/",
];

/// 判定一个相对路径是不是本地资产（用于过滤外链）
fn looks_like_local_asset(rel: &str) -> bool {
    // 防穿越：含 .. 的拒绝
    if rel.contains("..") {
        return false;
    }
    // 外链 / 绝对路径 / asset 协议 → 不是本地资产
    if rel.starts_with("http://")
        || rel.starts_with("https://")
        || rel.starts_with("asset:")
        || rel.starts_with('/')
        || rel.contains("://")
    {
        return false;
    }
    // Windows 绝对路径（C:\ 或 C:/）
    let bytes = rel.as_bytes();
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\')
    {
        return false;
    }
    // 必须以已知前缀开头
    KNOWN_PREFIXES.iter().any(|p| rel.starts_with(p))
}

/// 把路径里的 Markdown 反斜杠转义去掉（`kb\_assets` → `kb_assets`），再做 URL-decode。
///
/// 为什么要反转义：Word 导入的旧笔记里，`<img>` 被 alt 里的空行截成两段纯文本，
/// 保存时被 tiptap-markdown 转义成 `&lt;img ... src="kb-asset://kb\_assets/..." /&gt;` 落库。
/// 前端 `repairBrokenImgTags` 加载时会把它修回图片，但库里仍是转义形态；这里不反转义的话
/// 路径以 `kb\_assets/` 开头，`looks_like_local_asset` 判成「不是本地资产」→ 图片文件永远不上传，
/// 另一端同步下来图片位置就是空白。
///
/// 只去掉紧跟 ASCII 标点的反斜杠（CommonMark 可转义的范围），其余原样保留。
fn url_decode(s: &str) -> String {
    let mut unescaped = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&next) = chars.peek() {
                if next.is_ascii_punctuation() {
                    unescaped.push(next);
                    chars.next();
                    continue;
                }
            }
        }
        unescaped.push(c);
    }
    urlencoding::decode(&unescaped)
        .map(|c| c.into_owned())
        .unwrap_or(unescaped)
}

/// 正文里还留着「转义路径」的笔记（见 [`url_decode`]）。增量扫描每次都把它们带上：
/// 升级前已经按旧规则扫过（引用数 0），不重扫就永远不会上传这些图片。
/// 这类笔记很少，用户在编辑器里改动保存一次后正文就是干净的 `<img>`，自然不再命中。
/// 不走 schema 迁移清 `attachment_scan_at`：升版本会让旧版应用 / MCP 拒绝打开新库，不值当。
const ESCAPED_ASSET_REF_SQL: &str = "instr(content, 'kb-asset://kb\\_') > 0 \
     OR instr(content, 'kb-asset://dev-kb\\_') > 0";

/// 从笔记 content 中提取所有"本地资产相对路径"（去重，保持稳定顺序）
pub fn extract_local_refs(content: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut seen = std::collections::HashSet::new();

    // `kb-asset://<rel>` 引用 —— 放最前面，因为这是实际最常见的形式：前端给所有图片/视频/资产的 src
    // 都改写成 `kb-asset://...`，多见于 `<img src="kb-asset://...">` / `<video src="kb-asset://...">`
    // HTML 标签（被 tiptap-markdown 原样存进 .md）。捕获组 1 已是剥掉 `kb-asset://` 后的相对路径。
    //
    // 先扫带引号的属性值（能完整拿到含空格 / 括号的文件名），记下它们占的区间；
    // 再扫裸的 kb-asset://（markdown 链接等），落在这些区间里的跳过，免得再收一个截断的假路径。
    let mut quoted_spans: Vec<(usize, usize)> = Vec::new();
    for cap in re_kb_asset_quoted().captures_iter(content) {
        if let Some(p) = cap.get(1).or_else(|| cap.get(2)) {
            quoted_spans.push((p.start(), p.end()));
            let decoded = url_decode(strip_fragment_query(p.as_str()));
            if looks_like_local_asset(&decoded) && seen.insert(decoded.clone()) {
                out.push(decoded);
            }
        }
    }
    for cap in re_kb_asset().captures_iter(content) {
        if let Some(p) = cap.get(1) {
            if quoted_spans
                .iter()
                .any(|(s, e)| p.start() >= *s && p.start() <= *e)
            {
                continue;
            }
            let decoded = url_decode(p.as_str());
            if looks_like_local_asset(&decoded) && seen.insert(decoded.clone()) {
                out.push(decoded);
            }
        }
    }

    // markdown 图片（[2] 是 path）—— 兼容旧 / 导入笔记里的纯 markdown 写法 `![](kb_assets/...)`
    for cap in re_md_image().captures_iter(content) {
        if let Some(p) = cap.get(2) {
            let decoded = url_decode(p.as_str());
            if looks_like_local_asset(&decoded) && seen.insert(decoded.clone()) {
                out.push(decoded);
            }
        }
    }

    // markdown 链接（注意先把已捕获的图片位置 mask 掉避免重复）
    // 简化做法：直接扫描链接；图片以 ! 开头，链接不以 ! 开头，但 re_md_link 会两都匹配。
    // 这里靠 seen 去重，保证同一 path 只入一次。
    for cap in re_md_link().captures_iter(content) {
        if let Some(p) = cap.get(2) {
            let decoded = url_decode(p.as_str());
            if looks_like_local_asset(&decoded) && seen.insert(decoded.clone()) {
                out.push(decoded);
            }
        }
    }

    // wiki 嵌入 `![[file]]` —— 形如 `kb_assets/images/xxx.png` 或裸文件名
    // 这里只收带已知前缀的完整路径形式；裸文件名（Obsidian 语义）不进 sync（语义不明）
    for cap in re_wiki_embed().captures_iter(content) {
        if let Some(p) = cap.get(1) {
            let decoded = url_decode(p.as_str().trim());
            if looks_like_local_asset(&decoded) && seen.insert(decoded.clone()) {
                out.push(decoded);
            }
        }
    }

    out
}

/// 单条引用的扫描结果（计算完 hash 后入库前的中间表示）
#[derive(Debug, Clone)]
pub struct ScannedRef {
    pub local_rel_path: String,
    pub sha256_hex: String,
    pub size: i64,
    pub mime: Option<String>,
}

/// 按相对路径计算 hash + size + mime。
///
/// 文件不存在 / 读失败 / 0 字节 → `Err(原因)`，调用方跳过该引用。
/// 0 字节也算失败：上传一个空文件只会让对端拿到「播不了的空视频」，不如明确报出来。
///
/// 按块流式算 hash，不把整个文件读进内存：几百 MB 的视频在手机上整份 `fs::read`
/// 内存峰值太高。
fn try_resolve(data_dir: &Path, rel: &str) -> Result<ScannedRef, String> {
    let abs: PathBuf = data_dir.join(rel);
    let (sha, size) = match sha256_hex_file(&abs) {
        Ok(v) => v,
        Err(e) => {
            log::warn!("[attachment-scan] 读取失败 {} ({}), 跳过", abs.display(), e);
            return Err(if e.kind() == std::io::ErrorKind::NotFound {
                "不存在".to_string()
            } else {
                format!("读取失败（{}）", e)
            });
        }
    };
    if size == 0 {
        log::warn!("[attachment-scan] 文件为空 {}, 跳过", abs.display());
        return Err("是空文件（0 字节）".to_string());
    }
    let mime = mime_from_ext(rel);
    Ok(ScannedRef {
        local_rel_path: rel.to_string(),
        sha256_hex: sha,
        size: size as i64,
        mime,
    })
}

/// 流式计算文件 sha256 hex + 字节数（与对整份字节算出的 hash 完全一致）
fn sha256_hex_file(path: &Path) -> std::io::Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    let mut total: u64 = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        total += n as u64;
    }
    Ok((format!("{:x}", h.finalize()), total))
}

/// 简易扩展名 → MIME 推断（只覆盖项目常见类型）
fn mime_from_ext(rel: &str) -> Option<String> {
    let ext = Path::new(rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())?;
    let m = match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "txt" => "text/plain",
        "md" => "text/markdown",
        "zip" => "application/zip",
        _ => return Some(format!("application/octet-stream")),
    };
    Some(m.to_string())
}

/// 扫描一条笔记的 content，识别本地资产引用，计算 hash 并 upsert 到 note_attachments。
///
/// 返回成功 upsert 的引用数（不存在的文件被跳过且不计入）。
pub fn scan_note(
    db: &Database,
    data_dir: &Path,
    note_id: i64,
    content: &str,
) -> Result<usize, AppError> {
    scan_note_inner(db, data_dir, note_id, content).map(|(count, _)| count)
}

/// 同 [`scan_note`]，另外返回「引用了但本机拿不到的附件」清单：`(相对路径, 原因)`。
fn scan_note_inner(
    db: &Database,
    data_dir: &Path,
    note_id: i64,
    content: &str,
) -> Result<(usize, Vec<(String, String)>), AppError> {
    let refs = extract_local_refs(content);
    // 先把文件 IO + hash 全做完（**不持锁**），再一次性写库。
    // 逐条 upsert 会在全库扫描时产生近万次 Mutex 加解锁，与主线程上的同步 Command
    // 争锁 → 扫描期间点笔记转圈。见 `Database::upsert_attachment_refs_batch` 的文档。
    let mut resolved: Vec<(String, String, i64, Option<String>)> = Vec::with_capacity(refs.len());
    let mut missing: Vec<(String, String)> = Vec::new();
    for rel in refs {
        match try_resolve(data_dir, &rel) {
            Ok(s) => resolved.push((s.local_rel_path, s.sha256_hex, s.size, s.mime)),
            Err(reason) => missing.push((rel, reason)),
        }
    }
    let count = db.upsert_attachment_refs_batch(note_id, &resolved)?;
    let _ = sha256_hex; // 防止 import 未使用警告（保留接口对齐）
    Ok((count, missing))
}

/// 一条「笔记引用了但本机拿不到」的附件（push 时放进 errors 提示用户）
#[derive(Debug, Clone)]
pub struct MissingRef {
    pub note_title: String,
    pub rel_path: String,
    /// 「不存在」/「是空文件（0 字节）」/「读取失败（…）」
    pub reason: String,
}

/// 增量扫描结果
#[derive(Debug, Default)]
pub struct ScanReport {
    /// 成功 upsert 的引用数
    pub refs: usize,
    /// 本轮重扫的笔记里，引用了但本机拿不到的附件
    pub missing: Vec<MissingRef>,
}

/// 全库扫描：遍历所有活跃笔记（is_deleted=0），对每条调 scan_note。
///
/// **增量**：只处理 `attachment_scan_at IS NULL OR attachment_scan_at <> updated_at` 的笔记
/// （v38 起新增的标记列）—— 上次扫过且笔记没动 = 跳过。Push 前自动跑也只重扫真正变更的笔记。
/// 首次升级：`attachment_scan_at` 是 NULL → 第一次 push 仍全库扫一遍，之后稳态只扫变更。
///
/// `force_full=true` 时退化为全库扫，给设置页"重建附件索引"按钮用（用户能强制重建）。
pub fn scan_all_active_notes(db: &Database, data_dir: &Path) -> Result<usize, AppError> {
    scan_active_notes_inner(db, data_dir, false).map(|r| r.refs)
}

/// 同 [`scan_all_active_notes`]（增量），并带回「引用了但本机拿不到的附件」清单。
///
/// 只报本轮重扫到的笔记（即刚改过的）：笔记一改就报一次，不会因为老笔记里早就失效的图片
/// 每次同步都报错。
pub fn scan_all_active_notes_report(
    db: &Database,
    data_dir: &Path,
) -> Result<ScanReport, AppError> {
    scan_active_notes_inner(db, data_dir, false)
}

/// 强制全库重扫（清空 `attachment_scan_at` 后重扫）。给"重建附件索引"按钮用。
pub fn scan_all_active_notes_force(db: &Database, data_dir: &Path) -> Result<usize, AppError> {
    scan_active_notes_inner(db, data_dir, true).map(|r| r.refs)
}

fn scan_active_notes_inner(
    db: &Database,
    data_dir: &Path,
    force_full: bool,
) -> Result<ScanReport, AppError> {
    // 选 id：增量模式只挑 scan 标记落后于 updated_at 的；force_full 拿全量
    let note_ids: Vec<i64> = {
        let conn = db.conn_lock()?;
        // P2-b：判据用 `<>`（不等）而非 `<`（落后）。pull 的 update_note_synced 会把
        // updated_at 设成远端 entry 的值，可能比本地原值旧（如 is_daily / is_hidden 元数据
        // 对齐场景）→ updated_at "回退" → 用 `<` 时 scan_at 恒 >= updated_at → 该笔记永久
        // 跳过增量扫描、附件引用变更再也扫不到。改 `<>` 后任何 updated_at 变动（变新或
        // 变旧）都触发一次重扫，扫完 mark_scanned 把 scan_at 对齐 → 下次正常跳过。
        let sql = if force_full {
            "SELECT id FROM notes WHERE is_deleted = 0".to_string()
        } else {
            format!(
                "SELECT id FROM notes
                 WHERE is_deleted = 0
                   AND (attachment_scan_at IS NULL OR attachment_scan_at <> updated_at
                        OR {ESCAPED_ASSET_REF_SQL})"
            )
        };
        let mut stmt = conn.prepare(&sql)?;
        // 不能直接把 collect 当 block 返回值（stmt/conn 会比 collect 结果先 drop）
        let rows: Vec<i64> = stmt
            .query_map([], |r| r.get::<_, i64>(0))?
            .filter_map(|r| r.ok())
            .collect();
        rows
    };

    if note_ids.is_empty() {
        return Ok(ScanReport::default());
    }
    log::debug!(
        "[attachment-scan] {} 条笔记待扫描（force_full={}）",
        note_ids.len(),
        force_full
    );

    let mut report = ScanReport::default();
    for id in note_ids {
        // 单独 lock 读 content + updated_at；scan_note 内部会再 lock 写 upsert
        let row: Option<(String, String, String, Option<String>)> = {
            let conn = db.conn_lock()?;
            conn.query_row(
                "SELECT content, updated_at, title, attachment_scan_at FROM notes
                 WHERE id = ?1 AND is_deleted = 0",
                [id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .ok()
        };
        if let Some((content, updated_at, title, scan_at)) = row {
            // 只对「自上次扫描后真的改过」的笔记报缺失；带转义路径、每次都会被重扫的老笔记
            // （ESCAPED_ASSET_REF_SQL）不重复报，免得每次同步都拿同一条旧问题吵用户
            let changed = scan_at.as_deref() != Some(updated_at.as_str());
            match scan_note_inner(db, data_dir, id, &content) {
                Ok((n, missing)) => {
                    report.refs += n;
                    for (rel_path, reason) in missing.into_iter().filter(|_| changed) {
                        report.missing.push(MissingRef {
                            note_title: title.clone(),
                            rel_path,
                            reason,
                        });
                    }
                    // 标记本笔记已扫描到 updated_at 这个时刻；下次 update_note 把
                    // updated_at 推到更新值时，scan_at < updated_at 自动重新进入扫描集
                    if let Err(e) = mark_scanned(db, id, &updated_at) {
                        log::warn!("[attachment-scan] 标记 note#{} 扫描时间失败: {}", id, e);
                    }
                }
                Err(e) => log::warn!("[attachment-scan] 笔记 {} 扫描失败: {}", id, e),
            }
        }
    }
    Ok(report)
}

/// 把笔记的 `attachment_scan_at` 标记到 `scanned_to`（一般是该笔记当前的 `updated_at`）。
/// 不动 `updated_at`，单纯写元数据。
fn mark_scanned(db: &Database, note_id: i64, scanned_to: &str) -> Result<(), AppError> {
    let conn = db.conn_lock()?;
    conn.execute(
        "UPDATE notes SET attachment_scan_at = ?1 WHERE id = ?2",
        rusqlite::params![scanned_to, note_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_md_image() {
        let s = "![avatar](kb_assets/images/me.png) 中间文字 ![](pdfs/spec.pdf)";
        let refs = extract_local_refs(s);
        assert_eq!(refs.len(), 2);
        assert!(refs.contains(&"kb_assets/images/me.png".to_string()));
        assert!(refs.contains(&"pdfs/spec.pdf".to_string()));
    }

    #[test]
    fn extract_md_link_with_local_asset() {
        let s = "下载 [PPT 文件](sources/intro.pptx) 看看";
        let refs = extract_local_refs(s);
        assert_eq!(refs, vec!["sources/intro.pptx".to_string()]);
    }

    #[test]
    fn extract_wiki_embed() {
        let s = "![[kb_assets/images/wiki.jpg|400]]";
        let refs = extract_local_refs(s);
        assert_eq!(refs, vec!["kb_assets/images/wiki.jpg".to_string()]);
    }

    #[test]
    fn skip_http_and_asset_protocol() {
        let s = r#"
            ![](https://example.com/x.png)
            ![](http://example.com/y.jpg)
            ![](asset://localhost/z.png)
        "#;
        let refs = extract_local_refs(s);
        assert!(refs.is_empty(), "外链/asset 协议不应进入本地资产清单; got = {:?}", refs);
    }

    #[test]
    fn skip_path_traversal_and_absolute() {
        let s = "![](../secret.png) ![](/etc/passwd) ![](C:/Windows/x.dll)";
        let refs = extract_local_refs(s);
        assert!(refs.is_empty(), "穿越/绝对路径必须拒绝; got = {:?}", refs);
    }

    #[test]
    fn skip_unknown_prefix() {
        let s = "![](random_dir/x.png)";
        let refs = extract_local_refs(s);
        assert!(refs.is_empty(), "未知前缀不算本地资产");
    }

    #[test]
    fn url_decode_works() {
        let s = "![](kb_assets/images/has%20space.png)";
        let refs = extract_local_refs(s);
        assert_eq!(refs, vec!["kb_assets/images/has space.png".to_string()]);
    }

    // ───────── 修 Bug：识别 kb-asset:// 形式的图片/视频引用（这才是实际形式） ─────────

    #[test]
    fn extract_kb_asset_in_html_img_and_video() {
        let s = r#"
            <p>文字</p>
            <img src="kb-asset://kb_assets/images/1/photo.png" alt="x" />
            <video src="kb-asset://kb_assets/videos/3/clip.mp4" controls></video>
            <iframe src="https://player.bilibili.com/x"></iframe>
        "#;
        let refs = extract_local_refs(s);
        assert!(refs.contains(&"kb_assets/images/1/photo.png".to_string()), "got {:?}", refs);
        assert!(refs.contains(&"kb_assets/videos/3/clip.mp4".to_string()), "got {:?}", refs);
        assert_eq!(refs.len(), 2, "外链 iframe 不该被抓; got {:?}", refs);
    }

    /// 客户反馈：185MB 视频显示同步成功但网盘没有。视频节点 src 不做 percent-encode，
    /// 文件名含空格 / 括号时旧正则只拿到半截路径 → 视频永远不上传。
    #[test]
    fn extract_video_with_spaces_and_parens_in_quoted_src() {
        let s = r#"<video src="kb-asset://kb_assets/videos/5/录屏 2026-12-04 (2).mp4" controls="true" data-video-id="ab12cd34"></video>
<video src='kb-asset://kb_assets/videos/5/Screen Recording.mov' controls></video>"#;
        let refs = extract_local_refs(s);
        assert_eq!(
            refs,
            vec![
                "kb_assets/videos/5/录屏 2026-12-04 (2).mp4".to_string(),
                "kb_assets/videos/5/Screen Recording.mov".to_string(),
            ],
            "不应再收截断的假路径"
        );
    }

    #[test]
    fn quoted_src_strips_fragment_and_decodes() {
        let s = r#"<img src="kb-asset://kb_assets/images/1/a%20b.png#w=300">"#;
        assert_eq!(extract_local_refs(s), vec!["kb_assets/images/1/a b.png".to_string()]);
    }

    /// 端到端：含空格的视频能进索引；引用了但不存在 / 0 字节的会进 missing 清单
    #[test]
    fn scan_report_lists_missing_and_empty_files() {
        let tmp = std::env::temp_dir().join(format!("kb-attach-report-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let dir = tmp.join("kb_assets").join("videos").join("9");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("录屏 (1).mp4"), b"MP4DATA").unwrap();
        std::fs::write(dir.join("empty.mp4"), b"").unwrap();

        let db = Database::init(":memory:").unwrap();
        let content = r#"<video src="kb-asset://kb_assets/videos/9/录屏 (1).mp4"></video>
<video src="kb-asset://kb_assets/videos/9/empty.mp4"></video>
<video src="kb-asset://kb_assets/videos/9/gone.mp4"></video>"#;
        let n = db
            .create_note(&crate::models::NoteInput {
                title: "视频笔记".into(),
                content: content.into(),
                folder_id: None,
            })
            .unwrap();

        let report = scan_all_active_notes_report(&db, &tmp).unwrap();
        assert_eq!(report.refs, 1);
        let refs = db.list_attachments_for_note(n.id).unwrap();
        assert_eq!(refs[0].local_rel_path, "kb_assets/videos/9/录屏 (1).mp4");
        assert_eq!(refs[0].size, 7);
        let mut missing: Vec<(String, String)> = report
            .missing
            .iter()
            .map(|m| (m.rel_path.clone(), m.reason.clone()))
            .collect();
        missing.sort();
        assert_eq!(missing.len(), 2, "got {:?}", missing);
        assert_eq!(missing[0].0, "kb_assets/videos/9/empty.mp4");
        assert!(missing[0].1.contains("0 字节"));
        assert_eq!(missing[1], ("kb_assets/videos/9/gone.mp4".into(), "不存在".into()));
        assert!(report.missing.iter().all(|m| m.note_title == "视频笔记"));

        // 笔记没动就不再重复报
        let again = scan_all_active_notes_report(&db, &tmp).unwrap();
        assert!(again.missing.is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn streaming_hash_matches_whole_buffer_hash() {
        let tmp = std::env::temp_dir().join(format!("kb-attach-hash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        // 跨越多个 1MB 块的数据
        let data: Vec<u8> = (0..(2 * 1024 * 1024 + 123)).map(|i| (i % 251) as u8).collect();
        let p = tmp.join("big.bin");
        std::fs::write(&p, &data).unwrap();
        let (h, n) = sha256_hex_file(&p).unwrap();
        use sha2::{Digest, Sha256};
        assert_eq!(h, format!("{:x}", Sha256::digest(&data)));
        assert_eq!(n, data.len() as u64);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn extract_kb_asset_in_markdown_image() {
        let s = "![cover](kb-asset://kb_assets/images/x.png) 文字 ![](kb-asset://dev-pdfs/y.pdf)";
        let refs = extract_local_refs(s);
        assert!(refs.contains(&"kb_assets/images/x.png".to_string()), "got {:?}", refs);
        assert!(refs.contains(&"dev-pdfs/y.pdf".to_string()), "got {:?}", refs);
        assert_eq!(refs.len(), 2);
    }

    #[test]
    fn extract_kb_asset_dedup_with_markdown_form() {
        // 同一路径既有 kb-asset:// 形式又有纯 markdown 形式（极端）→ 只入一次
        let s = "<img src=\"kb-asset://kb_assets/images/dup.png\"> ![](kb_assets/images/dup.png)";
        let refs = extract_local_refs(s);
        assert_eq!(refs, vec!["kb_assets/images/dup.png".to_string()]);
    }

    #[test]
    fn extract_kb_asset_enc_image() {
        let s = "<img src=\"kb-asset://kb_assets/images/1/secret.png.enc\">";
        let refs = extract_local_refs(s);
        assert_eq!(refs, vec!["kb_assets/images/1/secret.png.enc".to_string()]);
    }

    #[test]
    fn extract_kb_asset_url_encoded() {
        let s = "<img src=\"kb-asset://kb_assets/images/has%20space.png\">";
        let refs = extract_local_refs(s);
        assert_eq!(refs, vec!["kb_assets/images/has space.png".to_string()]);
    }

    #[test]
    fn kb_asset_with_unknown_prefix_rejected() {
        let s = "<img src=\"kb-asset://random_dir/x.png\">";
        let refs = extract_local_refs(s);
        assert!(refs.is_empty(), "未知前缀仍按白名单拒绝; got {:?}", refs);
    }

    #[test]
    fn dedup_same_path_referenced_multiple_times() {
        let s = "![](kb_assets/images/a.png) 然后 [](kb_assets/images/a.png)";
        let refs = extract_local_refs(s);
        assert_eq!(refs.len(), 1, "同一路径多次引用应只入一次");
    }

    #[test]
    fn dev_prefix_recognized() {
        let s = "![](dev-kb_assets/images/dev.png) ![](dev-pdfs/dev.pdf)";
        let refs = extract_local_refs(s);
        assert_eq!(refs.len(), 2);
    }

    #[test]
    fn mime_from_ext_common_types() {
        assert_eq!(mime_from_ext("a.png"), Some("image/png".into()));
        assert_eq!(mime_from_ext("a.PNG"), Some("image/png".into()), "应大小写不敏感");
        assert_eq!(mime_from_ext("a.pdf"), Some("application/pdf".into()));
        assert_eq!(mime_from_ext("a.docx").as_deref(), Some(
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
        ));
        assert_eq!(mime_from_ext("a.unknown"), Some("application/octet-stream".into()));
        assert_eq!(mime_from_ext("noext"), None);
    }

    /// 端到端：在临时目录建真实文件，调 scan_note 验证 hash 落库
    #[test]
    fn scan_note_e2e() {
        use crate::models::NoteInput;
        let tmp = std::env::temp_dir().join(format!(
            "kb-attach-scan-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let assets_dir = tmp.join("kb_assets").join("images");
        std::fs::create_dir_all(&assets_dir).unwrap();
        std::fs::write(assets_dir.join("hello.png"), b"PNG-FAKE-BYTES").unwrap();

        let db = Database::init(":memory:").unwrap();
        let note = db
            .create_note(&NoteInput {
                title: "笔记".into(),
                content: "![hello](kb_assets/images/hello.png)".into(),
                folder_id: None,
            })
            .unwrap();

        let count = scan_note(&db, &tmp, note.id, &note.content).unwrap();
        assert_eq!(count, 1);

        let refs = db.list_attachments_for_note(note.id).unwrap();
        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].local_rel_path, "kb_assets/images/hello.png");
        assert_eq!(refs[0].sha256_hex.len(), 64);
        assert_eq!(refs[0].size, 14);
        assert_eq!(refs[0].mime.as_deref(), Some("image/png"));

        // hash 稳定性：再扫一次 hash 不变
        let count2 = scan_note(&db, &tmp, note.id, &note.content).unwrap();
        assert_eq!(count2, 1);
        let refs2 = db.list_attachments_for_note(note.id).unwrap();
        assert_eq!(refs2[0].sha256_hex, refs[0].sha256_hex);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn scan_note_skips_missing_files() {
        let tmp = std::env::temp_dir().join(format!(
            "kb-attach-miss-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let db = Database::init(":memory:").unwrap();
        let nid = db
            .create_note(&crate::models::NoteInput {
                title: "T".into(),
                content: "![](kb_assets/images/不存在.png)".into(),
                folder_id: None,
            })
            .unwrap()
            .id;

        let count = scan_note(&db, &tmp, nid, "![](kb_assets/images/不存在.png)").unwrap();
        assert_eq!(count, 0, "文件不存在的引用应被跳过");
        assert!(db.list_attachments_for_note(nid).unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // ───────── Word 导入旧笔记：被截断后转义落库的 <img>，路径里带 `kb\_assets` ─────────

    #[test]
    fn extract_kb_asset_markdown_escaped_path() {
        let s = "前文\n\n&lt;img alt=\"文本\n\n描述已自动生成\" \
                 src=\"kb-asset://kb\\_assets/images/71/word-1795533811378-7.png\" /&gt;\n\n## 后文";
        let refs = extract_local_refs(s);
        assert_eq!(
            refs,
            vec!["kb_assets/images/71/word-1795533811378-7.png".to_string()]
        );
    }

    #[test]
    fn escaped_note_rescanned_even_if_already_marked() {
        let tmp = std::env::temp_dir().join(format!(
            "kb-attach-escaped-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let img_dir = tmp.join("kb_assets").join("images").join("71");
        std::fs::create_dir_all(&img_dir).unwrap();
        std::fs::write(img_dir.join("w.png"), b"PNG").unwrap();

        let db = crate::database::Database::init(":memory:").unwrap();
        let n = db
            .create_note(&crate::models::NoteInput {
                title: "word".into(),
                content: "&lt;img src=\"kb-asset://kb\\_assets/images/71/w.png\" /&gt;".into(),
                folder_id: None,
            })
            .unwrap();
        // 模拟「升级前已按旧规则扫过」：scan_at 已对齐 updated_at、引用数 0
        let updated = note_updated_at(&db, n.id);
        mark_scanned(&db, n.id, &updated).unwrap();

        let count = scan_all_active_notes(&db, &tmp).unwrap();
        assert_eq!(count, 1, "含转义路径的笔记应被重扫并识别出图片");
        let refs = db.list_attachments_for_note(n.id).unwrap();
        assert_eq!(refs[0].local_rel_path, "kb_assets/images/71/w.png");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    // ───────── Bug 13：增量 scan ─────────

    fn note_scan_at(db: &crate::database::Database, id: i64) -> Option<String> {
        let conn = db.conn_lock().unwrap();
        conn.query_row(
            "SELECT attachment_scan_at FROM notes WHERE id = ?1",
            [id],
            |r| r.get::<_, Option<String>>(0),
        )
        .unwrap()
    }

    fn note_updated_at(db: &crate::database::Database, id: i64) -> String {
        let conn = db.conn_lock().unwrap();
        conn.query_row(
            "SELECT updated_at FROM notes WHERE id = ?1",
            [id],
            |r| r.get::<_, String>(0),
        )
        .unwrap()
    }

    #[test]
    fn incremental_scan_marks_attachment_scan_at() {
        let tmp = std::env::temp_dir().join("kb_incr_scan_test_a");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let db = crate::database::Database::init(":memory:").unwrap();
        let n = db
            .create_note(&crate::models::NoteInput {
                title: "x".into(),
                content: "纯文本无附件".into(),
                folder_id: None,
            })
            .unwrap();
        assert_eq!(note_scan_at(&db, n.id), None, "刚创建应是 NULL");

        let scanned = scan_all_active_notes(&db, &tmp).unwrap();
        assert_eq!(scanned, 0, "无附件 → upsert 数 0");
        let updated = note_updated_at(&db, n.id);
        assert_eq!(
            note_scan_at(&db, n.id).as_deref(),
            Some(updated.as_str()),
            "scan 完应把 scan_at 标到当前 updated_at"
        );

        // 第二次同样调用 → 没有变更 → scan_at 不变（笔记本身没动）
        scan_all_active_notes(&db, &tmp).unwrap();
        assert_eq!(note_scan_at(&db, n.id).as_deref(), Some(updated.as_str()));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn note_updated_again_re_enters_scan_set() {
        let tmp = std::env::temp_dir().join("kb_incr_scan_test_b");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let db = crate::database::Database::init(":memory:").unwrap();
        let n = db
            .create_note(&crate::models::NoteInput {
                title: "x".into(),
                content: "v1".into(),
                folder_id: None,
            })
            .unwrap();
        scan_all_active_notes(&db, &tmp).unwrap();
        let scan1 = note_scan_at(&db, n.id);
        assert!(scan1.is_some());

        // 改 updated_at 到一个明显更晚的时间（避免同一秒内 < 不成立）
        {
            let conn = db.conn_lock().unwrap();
            conn.execute(
                "UPDATE notes SET content = 'v2', updated_at = '2099-12-31 23:59:59' WHERE id = ?1",
                [n.id],
            )
            .unwrap();
        }

        scan_all_active_notes(&db, &tmp).unwrap();
        assert_eq!(
            note_scan_at(&db, n.id).as_deref(),
            Some("2099-12-31 23:59:59"),
            "应被重扫并把 scan_at 推到新 updated_at"
        );
        assert_ne!(scan1.as_deref(), Some("2099-12-31 23:59:59"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// P2-b：updated_at "回退"（被 pull 的 update_note_synced 设成更早的远端值，
    /// 如 is_daily / is_hidden 元数据对齐场景）也必须重新进入增量扫描集 ——
    /// 判据是 `<>` 而非 `<`。旧代码（`<`）下本测试会失败：scan_at 恒 >= 回退后的
    /// updated_at → 该笔记永久跳过增量扫描。
    #[test]
    fn updated_at_rolled_back_re_enters_scan_set() {
        let tmp = std::env::temp_dir().join("kb_incr_scan_test_rollback");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let db = crate::database::Database::init(":memory:").unwrap();
        let n = db
            .create_note(&crate::models::NoteInput {
                title: "x".into(),
                content: "v1".into(),
                folder_id: None,
            })
            .unwrap();
        scan_all_active_notes(&db, &tmp).unwrap();
        let scan1 = note_scan_at(&db, n.id);
        assert!(scan1.is_some());

        // 模拟 pull 的 update_note_synced：把 updated_at 设成比 scan_at 更早的值（回退）
        {
            let conn = db.conn_lock().unwrap();
            conn.execute(
                "UPDATE notes SET updated_at = '2000-01-01 00:00:00' WHERE id = ?1",
                [n.id],
            )
            .unwrap();
        }

        scan_all_active_notes(&db, &tmp).unwrap();
        assert_eq!(
            note_scan_at(&db, n.id).as_deref(),
            Some("2000-01-01 00:00:00"),
            "updated_at 回退后也应被重扫并把 scan_at 对齐到回退值（P2-b）"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn force_full_rescans_even_when_unchanged() {
        let tmp = std::env::temp_dir().join("kb_incr_scan_test_c");
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();

        let db = crate::database::Database::init(":memory:").unwrap();
        let n = db
            .create_note(&crate::models::NoteInput {
                title: "x".into(),
                content: "v1".into(),
                folder_id: None,
            })
            .unwrap();
        scan_all_active_notes(&db, &tmp).unwrap();
        let scan1 = note_scan_at(&db, n.id);

        // 强制重扫——笔记没动，scan_at 仍被重写但值不变（侧证全量路径走过了 mark_scanned）
        scan_all_active_notes_force(&db, &tmp).unwrap();
        let scan2 = note_scan_at(&db, n.id);
        assert_eq!(scan1, scan2);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn migration_v37_to_v38_adds_attachment_scan_at_column() {
        let db = crate::database::Database::init(":memory:").unwrap();
        let cols: Vec<String> = {
            let conn = db.conn_lock().unwrap();
            let mut stmt = conn.prepare("PRAGMA table_info(notes)").unwrap();
            let rows: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .unwrap()
                .filter_map(|r| r.ok())
                .collect();
            rows
        };
        assert!(
            cols.contains(&"attachment_scan_at".to_string()),
            "v38 后 notes 表应有 attachment_scan_at 列; got = {:?}",
            cols
        );
    }
}
