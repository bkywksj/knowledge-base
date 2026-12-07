use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tauri::{Emitter, Runtime};
use walkdir::WalkDir;

use crate::database::Database;
use crate::error::AppError;
use crate::models::{
    ImportConflictPolicy, ImportProgress, ImportResult, NoteInput, OpenMarkdownResult, ScannedFile,
};
use crate::services::hash::sha256_hex;
use crate::services::quick_capture::{
    normalize_plain_text_for_markdown, preserve_md_indent_outside_fence,
};

/// 接受导入的纯文本扩展名（小写，不含点）。
/// .txt 与 .md 走同一通路：纯文本本身就是合法 markdown，无需独立 Service。
const TEXT_EXTENSIONS: &[&str] = &["md", "markdown", "txt"];

fn is_text_extension(ext: &str) -> bool {
    TEXT_EXTENSIONS.iter().any(|&e| e == ext)
}

/// 读取纯文本文件并自动嗅探编码。
///
/// 优先尝试 UTF-8（最常见、零开销）；失败时用 chardetng 推断（GBK / GB18030 /
/// Big5 / Shift_JIS 等中文 / 日文老 txt 大多落在这里），再用 encoding_rs 解码。
/// 解码用 `decode` 而非 `decode_without_bom_handling` —— 顺手吃掉文件头 BOM。
pub fn read_text_auto_encoding(path: &Path) -> Result<String, AppError> {
    let bytes = std::fs::read(path).map_err(AppError::Io)?;
    if let Ok(s) = std::str::from_utf8(&bytes) {
        // 去掉 UTF-8 BOM（\u{FEFF}），避免显示成行首怪字符
        return Ok(s.trim_start_matches('\u{FEFF}').to_owned());
    }
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(&bytes, true);
    let encoding = detector.guess(None, true);
    let (cow, _, _) = encoding.decode(&bytes);
    Ok(cow.into_owned())
}

/// 取文件扩展名小写形式（无后缀返回空字符串）。
fn ext_lower(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default()
}

pub struct ImportService;

impl ImportService {
    /// 扫描文件夹，返回所有 Markdown 文件列表（不导入）
    ///
    /// 每条带 `relative_dir`（相对扫描根的父目录，斜杠统一 '/'，根层为空串），
    /// 以及 `match_kind` + `existing_note_id` —— 扫描阶段就告诉前端哪些文件
    /// 已导入过（path 主判 / title+content_hash 兜底），便于弹窗展示分桶统计。
    pub fn scan_markdown_folder(
        db: &Database,
        folder_path: &str,
    ) -> Result<Vec<ScannedFile>, AppError> {
        let root = Path::new(folder_path);
        if !root.is_dir() {
            return Err(AppError::InvalidInput(format!(
                "路径不是文件夹: {}",
                folder_path
            )));
        }

        // 规范化根路径：后续要和每条文件的 parent 做 strip_prefix，统一到一套表示
        let root_canonical: PathBuf =
            std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());

        let mut files: Vec<ScannedFile> = WalkDir::new(root)
            .sort_by_file_name() // 同层按字母序稳定排序
            .into_iter()
            // T-009: 跳过 OB 配置目录 / 隐藏目录 / 常见噪音目录，避免把 .obsidian / .trash /
            // .git 这类内部状态当成笔记导入。是否应跳过由 should_skip_dir_entry 判断。
            .filter_entry(|e| !should_skip_dir_entry(e))
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file() && is_text_extension(&ext_lower(e.path())))
            .filter_map(|entry| {
                let path = entry.path();
                let name = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("未命名")
                    .to_string();
                let size = entry.metadata().map(|m| m.len()).unwrap_or(0);

                // relative_dir：相对根的父目录，使用正斜杠统一
                let parent = path.parent().unwrap_or(Path::new(""));
                let parent_canonical: PathBuf =
                    std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
                let relative_dir = parent_canonical
                    .strip_prefix(&root_canonical)
                    .ok()
                    .map(|p| {
                        p.components()
                            .filter_map(|c| c.as_os_str().to_str())
                            .collect::<Vec<_>>()
                            .join("/")
                    })
                    .unwrap_or_default();

                // 扫描阶段就做去重判定 —— 前端预览需要
                let (match_kind, existing_id) = detect_existing_match(db, path, &name)
                    .unwrap_or_else(|e| {
                        log::warn!(
                            "[scan] 检测重复失败（当成 new 处理）: {} -> {}",
                            path.display(),
                            e
                        );
                        ("new".to_string(), None)
                    });

                // 日期识别：文件夹名优先、文件名兜底。让前端预览能显示
                // 「其中 N 个将作为日记导入」，导入时也据此落 is_daily。
                let (detected_date, date_conflict) =
                    crate::services::daily_import::detect_date(&relative_dir, &name);

                Some(ScannedFile {
                    path: path.to_string_lossy().to_string(),
                    relative_dir,
                    name,
                    size,
                    match_kind,
                    existing_note_id: existing_id,
                    detected_date,
                    date_conflict,
                })
            })
            .collect();

        // 二次排序：先按相对目录，再按文件名，确保前端展示稳定
        files.sort_by(|a, b| {
            a.relative_dir
                .cmp(&b.relative_dir)
                .then_with(|| a.name.cmp(&b.name))
        });

        Ok(files)
    }

    /// 按指定文件路径列表导入 Markdown 文件
    ///
    /// - `base_folder_id`: 导入到哪个文件夹下。None = 根
    /// - `root_path`: 扫描的根路径。传了才能按相对路径重建目录树；不传则全部平铺到 base
    /// - `preserve_root`: 是否在 base 下多套一层"源文件夹名"。需要 root_path 存在
    /// - `policy`: 已存在的文件怎么办（Skip / Duplicate）
    /// - `daily_mode`: true = 按「日期文件夹/笔记.md」结构把笔记标记成日记
    ///   （日期由 `ScannedFile.detected_date` 同一套逻辑识别）。
    ///   同一天有多篇时**只认领第一篇** —— 日记是一天一篇，多认会让日记页出现重复日期。
    ///   其余篇保持普通笔记，用户可事后在日记页用「整理历史日记」按冲突策略合并进当天。
    ///
    /// 同名文件夹按 (parent_id, name) 复用已有记录，避免重复创建。
    /// 每条成功导入的笔记都会写入 canonical `source_file_path`，方便下次导入时去重。
    pub async fn import_selected_files<R: Runtime, E: Emitter<R>>(
        db: &Database,
        file_paths: &[String],
        base_folder_id: Option<i64>,
        root_path: Option<&str>,
        preserve_root: bool,
        policy: ImportConflictPolicy,
        daily_mode: bool,
        app_data_dir: &Path,
        emitter: &E,
    ) -> Result<ImportResult, AppError> {
        let total = file_paths.len();
        // 本批已认领的日期 —— 保证「一天一篇」，同一天的后续文件不再认领
        let mut claimed_dates: std::collections::HashSet<String> = std::collections::HashSet::new();
        // 被认领成日记的笔记 id —— 导入结束后统一摘出日期文件夹（见循环后的收尾）
        let mut claimed_note_ids: Vec<i64> = Vec::new();
        let mut daily_marked = 0usize;
        let mut daily_extra_notes = 0usize;
        let mut imported = 0usize;
        let mut skipped = 0usize;
        let mut duplicated = 0usize;
        let mut errors = Vec::new();
        // T-009 frontmatter 统计
        let mut tags_attached = 0usize;
        let mut frontmatter_parsed = 0usize;
        // T-009 Commit 2 附件复制统计
        let mut attachments_copied = 0usize;
        let mut attachments_missing: Vec<String> = Vec::new();
        // 跳转所需的 ID 列表
        let mut note_ids: Vec<i64> = Vec::new();
        let mut existing_note_ids: Vec<i64> = Vec::new();

        // 提供了 root_path 时，在那里建附件索引（OB vault 模式，全库共享一份）；
        // 没传则按"每个 .md 同级目录"现场建索引（覆盖用户选零散文件、但每个文件
        // 旁边有 attachments/ 子目录或同级散图的 OB 单文件场景）。
        let attachment_index = match root_path {
            Some(rp) => crate::services::import_attachments::AttachmentIndex::build(Path::new(rp)),
            None => crate::services::import_attachments::AttachmentIndex::empty(),
        };
        // 零散文件场景下的 per-dir 索引缓存：parent_dir → 该目录下扫到的图片索引。
        // 多个文件来自同一目录时复用，避免重复 walkdir。
        let mut per_dir_index_cache: HashMap<PathBuf, crate::services::import_attachments::AttachmentIndex> =
            HashMap::new();

        // 预先算好根扫描路径（用于对每个文件算相对目录）+ 预先建"保留根"文件夹
        let root_canonical: Option<PathBuf> = root_path
            .map(Path::new)
            .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()));

        // 缓存：rel_path ("子A/子B") -> folder_id。空串键对应批次根 folder_id
        let mut folder_cache: HashMap<String, Option<i64>> = HashMap::new();

        // 若 preserve_root，在 base 下先建一个以 root basename 命名的文件夹作为批次根
        let batch_root_id = if preserve_root {
            if let Some(root_c) = root_canonical.as_ref() {
                let root_name = root_c
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("导入");
                match get_or_create_folder(db, base_folder_id, root_name) {
                    Ok(id) => Some(id),
                    Err(e) => {
                        errors.push(format!("创建根文件夹 {} 失败: {}", root_name, e));
                        base_folder_id
                    }
                }
            } else {
                base_folder_id
            }
        } else {
            base_folder_id
        };
        folder_cache.insert(String::new(), batch_root_id);

        for (i, file_path_str) in file_paths.iter().enumerate() {
            let file_path = Path::new(file_path_str);
            let file_name = file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名")
                .to_string();

            // 发送进度事件
            let _ = emitter.emit(
                "import:progress",
                ImportProgress {
                    current: i + 1,
                    total,
                    file_name: file_name.clone(),
                },
            );

            // 读取文件内容（自动嗅探 UTF-8 / GBK 等编码，兼容老 .txt）
            let content = match read_text_auto_encoding(file_path) {
                Ok(c) => c,
                Err(e) => {
                    errors.push(format!("{}: 读取失败 - {}", file_name, e));
                    continue;
                }
            };

            // 跳过空文件
            if content.trim().is_empty() {
                skipped += 1;
                continue;
            }

            // ─── T-009: 解析 frontmatter，剥离 yaml block 后才是真正的笔记正文 ───
            let (front_matter, body_content) =
                crate::services::markdown::parse_frontmatter(&content);
            if front_matter.is_some() {
                frontmatter_parsed += 1;
            }

            // ─── 去重判定（与 scan 阶段用同一套逻辑，避免扫描后文件被改动造成不一致）
            // 注意：去重比对用 body_content（剥离 frontmatter 后），与 import 实际写库内容
            // 保持一致，避免"frontmatter 改了但正文没改"被误判为新笔记
            let canonical_path = canonicalize_path(file_path);
            let fm_title = front_matter.as_ref().and_then(|fm| fm.title.clone());
            let title = fm_title
                .or_else(|| extract_title(&body_content))
                .unwrap_or_else(|| file_name.clone());
            let (match_kind, existing_id) = match detect_existing_match_with_content(
                db,
                &canonical_path,
                &title,
                &body_content,
            ) {
                Ok(v) => v,
                Err(e) => {
                    errors.push(format!("{}: 去重检测失败 - {}", file_name, e));
                    continue;
                }
            };

            // 冲突策略分支
            let final_title = match (match_kind.as_str(), policy) {
                ("new", _) => title,
                (_, ImportConflictPolicy::Skip) => {
                    skipped += 1;
                    // 记下命中的已有笔记 ID，供前端"重复命中也跳"用
                    if let Some(id) = existing_id {
                        existing_note_ids.push(id);
                    }
                    continue;
                }
                (_, ImportConflictPolicy::Duplicate) => {
                    // 副本直接加 " (2)" 后缀。重复多次导入会累积为 (2) (2)...
                    // 不查 DB 严格唯一化 —— 用户选副本就是明确要一条独立记录，不追求唯一命名
                    duplicated += 1;
                    format!("{} (2)", title)
                }
            };

            // ─── 定位这条笔记要挂的文件夹 ───
            let target_folder_id = match root_canonical.as_ref() {
                Some(root_c) => {
                    let rel_dir = compute_relative_dir(file_path, root_c);
                    match ensure_folder_path(db, &rel_dir, batch_root_id, &mut folder_cache) {
                        Ok(id) => id,
                        Err(e) => {
                            errors.push(format!("{}: 创建目录失败 - {}", file_name, e));
                            continue;
                        }
                    }
                }
                None => batch_root_id,
            };

            // .txt 来源是 plain text，需要做两道规范化才能正确渲染：
            // 1. 合并孤立列表标记（Notion / 飞书风格的 "1.\n内容" 模式）
            // 2. 行首 ASCII 空格 → NBSP（避免被 markdown 当代码块或 trim 掉）
            // .md / .markdown 走 fence-aware 的轻量处理：fence 外行首空格 → NBSP，
            // 保留 YAML / 树状目录 / 代码片段的视觉缩进；fence 内（``` ... ```）原样
            // 保留不动，避免污染真正的代码块。
            let final_content = match ext_lower(file_path).as_str() {
                "txt" => normalize_plain_text_for_markdown(&body_content),
                _ => preserve_md_indent_outside_fence(&body_content),
            };

            let input = NoteInput {
                title: final_title.clone(),
                content: final_content,
                folder_id: target_folder_id,
            };

            match db.create_note(&input) {
                Ok(note) => {
                    // 记录新建的笔记 ID，给前端"导入后跳转"用
                    note_ids.push(note.id);
                    // 写入 canonical path，下次导入同一文件即可按 path 去重命中
                    // 注意：Duplicate 策略新建的副本也挂 canonical_path —— 这样下次
                    // 再导入同文件仍会命中 path，按用户当时选的策略处理，不会无限新建
                    let src_type = match ext_lower(file_path).as_str() {
                        "txt" => "txt",
                        _ => "md", // markdown / md 统一记 md
                    };
                    let _ = db.set_note_source_file(note.id, Some(&canonical_path), Some(src_type));

                    // ─── 日记识别：日期文件夹 / 日期文件名 → 标记成当天日记 ───
                    if daily_mode {
                        let rel_dir = root_canonical
                            .as_ref()
                            .map(|rc| compute_relative_dir(file_path, rc))
                            .unwrap_or_default();
                        if let (Some(date), _) =
                            crate::services::daily_import::detect_date(&rel_dir, &final_title)
                        {
                            // 一天一篇：本批已认领过该日期，或库里已有该天的日记，都不再认领
                            let already = claimed_dates.contains(&date)
                                || db.get_daily(&date).ok().flatten().is_some();
                            if already {
                                daily_extra_notes += 1;
                            } else if db.mark_note_as_daily(note.id, &date).is_ok() {
                                claimed_dates.insert(date);
                                claimed_note_ids.push(note.id);
                                daily_marked += 1;
                            }
                        }
                    }

                    // ─── T-009 + #9 Obsidian: 标签来源汇总（去重）───
                    // 1) frontmatter 里的 tags（YAML 显式列出）
                    // 2) body 里的行内 `#tag`（Obsidian 风格，支持嵌套 `#工作/周报`）
                    // 都走 get_or_create_tag_path，嵌套路径会自动建父子链（复用 v39 树形标签）
                    let mut tag_paths: Vec<String> = Vec::new();
                    if let Some(fm) = &front_matter {
                        tag_paths.extend(fm.tags.iter().cloned());
                    }
                    for inline_tag in extract_inline_hashtags(&body_content) {
                        tag_paths.push(inline_tag);
                    }
                    // 简单去重（保持首次出现顺序）
                    let mut seen_tags: std::collections::HashSet<String> =
                        std::collections::HashSet::new();
                    for tag_path in tag_paths.into_iter().filter(|t| seen_tags.insert(t.clone())) {
                        match db.get_or_create_tag_path(&tag_path) {
                            Ok(tag_id) => {
                                if db.add_tag_to_note(note.id, tag_id).is_ok() {
                                    tags_attached += 1;
                                }
                            }
                            Err(e) => {
                                log::warn!(
                                    "[import] 处理标签失败 ({}/{}): {}",
                                    final_title,
                                    tag_path,
                                    e
                                );
                            }
                        }
                    }

                    // ─── T-009 Commit 2: 复制图片附件 + body 路径重写 ───
                    // 先跑同步本地路径重写（按当前 .md 目录 / vault 根 / OB 索引）
                    let note_dir_for_local = file_path
                        .parent()
                        .map(|p| p.to_path_buf())
                        .unwrap_or_else(|| file_path.to_path_buf());
                    let local_root = root_canonical
                        .as_ref()
                        .map(|p| p.as_path())
                        .unwrap_or_else(|| note_dir_for_local.as_path());
                    // 索引选择：
                    // - vault 模式：全库共享的 `attachment_index`（root_path 提供时已建）
                    // - 零散文件模式：按 .md 同级目录按需建（命中缓存就复用）
                    //
                    // 这样 OB 用户从"导入 Markdown / TXT"选单个 .md 文件时，
                    // 同级 `attachments/` 子目录里的图片也能被 wiki 嵌入命中。
                    let per_file_index = if root_canonical.is_none() {
                        Some(
                            per_dir_index_cache
                                .entry(note_dir_for_local.clone())
                                .or_insert_with(|| {
                                    crate::services::import_attachments::AttachmentIndex::build_for_single_file(
                                        &note_dir_for_local,
                                    )
                                }),
                        )
                    } else {
                        None
                    };
                    let index_ref = per_file_index
                        .as_deref()
                        .unwrap_or(&attachment_index);
                    let mut current_body = input.content.clone();
                    match crate::services::import_attachments::rewrite_image_paths(
                        &current_body,
                        note.id,
                        &note_dir_for_local,
                        local_root,
                        index_ref,
                        app_data_dir,
                    ) {
                        Ok(rewrite) => {
                            if rewrite.copied > 0 {
                                attachments_copied += rewrite.copied;
                            }
                            for m in rewrite.missing {
                                attachments_missing.push(format!("{}: {}", final_title, m));
                            }
                            current_body = rewrite.new_body;
                        }
                        Err(e) => {
                            log::warn!("[import] 笔记 {} 本地图片重写失败: {}", note.id, e);
                        }
                    }

                    // 再跑外链下载（微信公众号/知乎等防盗链站点：下载到本地落盘）
                    match crate::services::import_attachments::rewrite_external_images(
                        &current_body,
                        note.id,
                        app_data_dir,
                    )
                    .await
                    {
                        Ok(rewrite) => {
                            if rewrite.copied > 0 {
                                attachments_copied += rewrite.copied;
                            }
                            for m in rewrite.missing {
                                attachments_missing.push(format!("{}: {}", final_title, m));
                            }
                            current_body = rewrite.new_body;
                        }
                        Err(e) => {
                            log::warn!("[import] 笔记 {} 外链图片下载失败: {}", note.id, e);
                        }
                    }

                    // 视频本地引用（与图片同步骤：先本地路径，再外链下载）
                    match crate::services::import_video_attachments::rewrite_video_paths(
                        &current_body,
                        note.id,
                        &note_dir_for_local,
                        local_root,
                        app_data_dir,
                    ) {
                        Ok(rewrite) => {
                            if rewrite.copied > 0 {
                                attachments_copied += rewrite.copied;
                            }
                            for m in rewrite.missing {
                                attachments_missing.push(format!("{}: {}", final_title, m));
                            }
                            current_body = rewrite.new_body;
                        }
                        Err(e) => {
                            log::warn!("[import] 笔记 {} 本地视频重写失败: {}", note.id, e);
                        }
                    }

                    // 视频外链下载
                    match crate::services::import_video_attachments::rewrite_external_videos(
                        &current_body,
                        note.id,
                        app_data_dir,
                    )
                    .await
                    {
                        Ok(rewrite) => {
                            if rewrite.copied > 0 {
                                attachments_copied += rewrite.copied;
                            }
                            for m in rewrite.missing {
                                attachments_missing.push(format!("{}: {}", final_title, m));
                            }
                            current_body = rewrite.new_body;
                        }
                        Err(e) => {
                            log::warn!("[import] 笔记 {} 外链视频下载失败: {}", note.id, e);
                        }
                    }

                    // 内容真的变了才回写，省一次 DB 写
                    if current_body != input.content {
                        if let Err(e) = db.update_note_content(note.id, &current_body) {
                            log::warn!("[import] 笔记 {} 图片重写后回写失败: {}", note.id, e);
                        }
                    }

                    if match_kind == "new" {
                        imported += 1;
                    }
                    // duplicate 计数已在上面分支累计，不重复加
                }
                Err(e) => {
                    errors.push(format!("{}: 导入失败 - {}", final_title, e));
                }
            }
        }

        // 日记收尾：把认领成日记的笔记摘出日期文件夹，再清掉因此变空的日期文件夹。
        //
        // 不这么做的话，`2020-05-26/日记.md` 导进来会留下一个"用户视角是空的"文件夹
        // （笔记列表强制过滤 is_daily=0），删它时反被告知"还有 1 篇笔记"，
        // 确认后当天日记进了回收站 —— 真实用户反馈的坑。日记只由 daily_date 组织即可。
        // 同一天有多篇时只有被认领的那篇会摘走，其余普通笔记仍留在原文件夹（文件夹也就不空）。
        if !claimed_note_ids.is_empty() {
            match db.detach_notes_from_folders(&claimed_note_ids) {
                Ok(folder_ids) => {
                    if let Err(e) = db.prune_empty_folders(&folder_ids) {
                        errors.push(format!("清理空日期文件夹失败: {}", e));
                    }
                }
                Err(e) => errors.push(format!("把日记移出日期文件夹失败: {}", e)),
            }
        }

        let result = ImportResult {
            imported,
            skipped,
            duplicated,
            errors,
            tags_attached,
            frontmatter_parsed,
            attachments_copied,
            attachments_missing,
            note_ids,
            existing_note_ids,
            daily_marked,
            daily_extra_notes,
        };

        let _ = emitter.emit("import:done", &result);

        Ok(result)
    }

    /// 打开单个 Markdown 文件：
    /// - 首次：创建新笔记并记录 source_file_path
    /// - 重复打开同一文件：复用已有笔记；若文件内容变化则同步回笔记
    ///
    /// 返回 (note_id, was_synced)：was_synced=true 表示发生了内容同步，
    /// 前端可据此显示轻量 toast。
    /// 打开单个外部 .md / .txt（入库 + 建立双向同步关联）
    ///
    /// `as_scratch`：这次打开是否按"临时编辑"处理。
    /// - 首次打开 → 直接写入 is_scratch
    /// - 复用已有笔记 → **只升不降**：临时笔记可以被提升为正式笔记，
    ///   但已经是正式笔记的绝不会因为这次选了"临时"而被悄悄移出主列表
    ///   （用户可能只是随手点错，代价是他以为笔记丢了）
    pub async fn import_single_markdown(
        db: &Database,
        file_path: &str,
        app_data_dir: &Path,
        as_scratch: bool,
    ) -> Result<OpenMarkdownResult, AppError> {
        let path = Path::new(file_path);

        // 路径规范化（绝对路径 + 大小写/斜杠统一），保证"同文件多种写法"去重
        let canonical: String = std::fs::canonicalize(path)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| file_path.to_string());

        let file_name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名")
            .to_string();

        let raw_content = read_text_auto_encoding(path)
            .map_err(|e| AppError::Custom(format!("读取文件失败: {} ({})", file_path, e)))?;

        if raw_content.trim().is_empty() {
            return Err(AppError::InvalidInput(format!(
                "文件内容为空: {}",
                file_path
            )));
        }

        // 去重：已有同 source_file_path 的活跃笔记 → 复用
        if let Some((existing_id, existing_content)) =
            db.find_active_note_by_source_path(&canonical)?
        {
            // 外部修改过文件 → 同步最新内容到笔记（含图片处理）
            //
            // 🔴 不能拿 existing_content 和 raw_content 直接比：库里存的是图片已换成本地
            // asset URL 的正文，而写回原文件时会按 note_url_mapping 还原成原始外链 ——
            // 只要文中有图片，两边就永远不等，每次打开都被当成"外部改过"，把所有外链图片
            // 重新串行下载一遍（用户反馈"双击 md 半天没反应"）并误弹"已同步"。
            // 改用 mtime：首次打开、每次同步、每次写回都会记下当时的文件 mtime，
            // 一致就说明这期间没有别的程序动过它。没记录过 mtime 的老笔记退回按内容比。
            let was_synced = match (db.get_writeback_mtime(existing_id)?, read_file_mtime(path)) {
                (Some(recorded), Some(current)) => recorded != current,
                _ => existing_content != raw_content,
            };
            if was_synced {
                let (processed, mappings) =
                    process_single_md_images(&raw_content, existing_id, path, app_data_dir, true)
                        .await;
                db.update_note_content(existing_id, &processed)?;
                // 重新打开 = 重置 URL 映射（外部可能换了图床/路径）
                let _ = db.clear_url_mappings(existing_id);
                let _ = db.insert_url_mappings(existing_id, &mappings);
                // 同步到笔记之后，把"上次写回时的 mtime"对齐为外部文件当前 mtime，
                // 否则下次保存时 mtime 不一致会误报"外部改过"
                if let Some(mt) = read_file_mtime(path) {
                    let _ = db.set_writeback_mtime(existing_id, mt);
                }
                log::info!(
                    "[open-md] 检测到 {} 内容变化，已同步到笔记 #{}",
                    canonical,
                    existing_id
                );
            } else {
                // 外部文件没变 + DB body 也跟磁盘一致；但 DB body 可能含历史
                // 未解析的图片引用（旧版本附件索引为空时遗留的 ![[IMG.png]] 死链）。
                // 用当前索引规则补跑一次：rewrite 对已是 asset URL 的引用是幂等的，
                // 没命中也是无副作用；只有真有"现在能命中但当时没命中"的情况才会改 body。
                // 不重置 mtime（外部 .md 确实没变）。
                // 不重试外链下载：库里还留着的外链都是上次下载失败的（图床慢 / 被墙），
                // 每次打开都重下一遍只会让用户再等一轮超时；它们照样能按原链接显示。
                let (processed, mappings) = process_single_md_images(
                    &existing_content,
                    existing_id,
                    path,
                    app_data_dir,
                    false,
                )
                .await;
                if processed != existing_content {
                    let _ = db.update_note_content(existing_id, &processed);
                    // 只追加、不清空：这里只改写了"这次新命中"的本地引用，之前已经本地化的
                    // 图（含下载过的外链）不在 mappings 里 —— 清空会让它们写回时对不上映射，
                    // 被当成新插的图拷进 <名>.assets/
                    let _ = db.insert_url_mappings(existing_id, &mappings);
                    log::info!(
                        "[open-md] 笔记 #{} 用当前索引规则补处理了历史未解析图片引用",
                        existing_id
                    );
                }
            }
            // 标题跟着文件走：以前只同步正文，文件一级标题改了以后笔记顶上还是第一次打开时的旧标题（用户反馈）。
            // 规则见 title_to_sync；用这次打开之前的临时标记判断（下面可能被「加入知识库」摘掉）
            if let Some(note) = db.get_note(existing_id)? {
                let was_scratch = db.get_note_scratch(existing_id).unwrap_or(false);
                let old_content = was_synced.then_some(existing_content.as_str());
                if let Some(new_title) =
                    title_to_sync(&note.title, old_content, &raw_content, &file_name, was_scratch)
                {
                    db.update_note_title(existing_id, &new_title)?;
                    log::info!("[open-md] 笔记 #{} 标题跟随源文件更新为「{}」", existing_id, new_title);
                }
            }
            // 复用已有笔记时"只升不降"：选了「加入知识库」就把临时标记摘掉，
            // 选了「临时编辑」却撞上一条正式笔记则保持原样（详见函数头注释）
            if !as_scratch {
                let _ = db.set_note_scratch(existing_id, false);
            }
            return Ok(OpenMarkdownResult {
                note_id: existing_id,
                was_synced,
                is_scratch: db.get_note_scratch(existing_id).unwrap_or(false),
            });
        }

        // 首次打开：创建笔记并记录来源
        let title = extract_title(&raw_content).unwrap_or(file_name);
        let input = NoteInput {
            title,
            content: raw_content.clone(),
            folder_id: None,
        };
        let note = db.create_note(&input)?;
        let src_type = match ext_lower(path).as_str() {
            "txt" => "txt",
            _ => "md",
        };
        let _ = db.set_note_source_file(note.id, Some(&canonical), Some(src_type));
        // 首次打开：按调用方选择打临时标记。写回原文件 / 冲突检测等能力不受影响，
        // 只是这条笔记不进主列表 / 搜索 / 双链
        if as_scratch {
            let _ = db.set_note_scratch(note.id, true);
        }

        // 处理图片：本地相对路径（同级目录） + 外链下载（绕开微信防盗链等）
        let (processed, mappings) =
            process_single_md_images(&raw_content, note.id, path, app_data_dir, true).await;
        if processed != raw_content {
            if let Err(e) = db.update_note_content(note.id, &processed) {
                log::warn!("[open-md] 笔记 {} 图片重写后回写失败: {}", note.id, e);
            }
        }
        let _ = db.insert_url_mappings(note.id, &mappings);
        // 首次打开就记录 mtime；之后笔记保存时的写回会比对它做冲突检测
        if let Some(mt) = read_file_mtime(path) {
            let _ = db.set_writeback_mtime(note.id, mt);
        }

        Ok(OpenMarkdownResult {
            note_id: note.id,
            was_synced: false,
            is_scratch: as_scratch,
        })
    }
}

/// 读取文件 mtime（秒级 unix timestamp）；失败返回 None
///
/// 给"打开 .md → 编辑 → 写回"流程做冲突检测：上次写回时记一个 mtime，
/// 下次写回前再读一次，如果不一致说明外部编辑器（VSCode 等）在期间改过文件。
pub fn read_file_mtime(path: &Path) -> Option<i64> {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

/// 单文件打开场景的图片处理：
///  - 本地相对路径（如 `./images/foo.png`）：以 .md 同级目录为锚点解析并复制到 kb_assets
///  - http(s):// 外链：下载到本地（含微信公众号防盗链处理）
///
/// 处理失败的引用保留原样，不会让笔记打开流程中断。
///
/// 返回 (处理后的 body, 替换映射)：映射 = `Vec<(原始 URL, 内部 asset URL)>`，
/// 给 open_markdown_file 写入 `note_url_mapping`，写回 .md 时按 internal_url 反查恢复原链接。
///
/// `fetch_remote=false` 只做本地引用改写、不碰网络（外链图片 / 视频保持原样）。
async fn process_single_md_images(
    body: &str,
    note_id: i64,
    md_path: &Path,
    app_data_dir: &Path,
    fetch_remote: bool,
) -> (String, Vec<(String, String)>) {
    let note_dir = md_path
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| md_path.to_path_buf());

    // 单文件场景没有 vault 根；用 .md 同级目录兼当 vault 根。
    //
    // 附件索引走 `build_for_single_file`（轻量）：扫 note_dir 自身（非递归）
    // + note_dir 下 attachments/assets/images/_resources 子目录（递归）。
    // 这样 OB 单文件场景里的 `![[IMG-xxx.png]]` 写法（按 basename 全局查）也能命中，
    // 不再只能靠相对路径解析。
    let single_file_index =
        crate::services::import_attachments::AttachmentIndex::build_for_single_file(&note_dir);
    let mut current = body.to_string();
    let mut all_mappings: Vec<(String, String)> = Vec::new();
    if let Ok(rewrite) = crate::services::import_attachments::rewrite_image_paths(
        &current,
        note_id,
        &note_dir,
        &note_dir,
        &single_file_index,
        app_data_dir,
    ) {
        current = rewrite.new_body;
        all_mappings.extend(rewrite.mappings);
    }
    if fetch_remote {
        if let Ok(rewrite) = crate::services::import_attachments::rewrite_external_images(
            &current,
            note_id,
            app_data_dir,
        )
        .await
        {
            current = rewrite.new_body;
            all_mappings.extend(rewrite.mappings);
        }
    }
    // 视频本地引用 + 外链下载（与图片同序：先本地，再外链）
    if let Ok(rewrite) = crate::services::import_video_attachments::rewrite_video_paths(
        &current,
        note_id,
        &note_dir,
        &note_dir,
        app_data_dir,
    ) {
        current = rewrite.new_body;
        all_mappings.extend(rewrite.mappings);
    }
    if fetch_remote {
        if let Ok(rewrite) = crate::services::import_video_attachments::rewrite_external_videos(
            &current,
            note_id,
            app_data_dir,
        )
        .await
        {
            current = rewrite.new_body;
            all_mappings.extend(rewrite.mappings);
        }
    }
    (current, all_mappings)
}

/// 计算某文件相对扫描根的父目录（斜杠统一为 '/'，根层为空串）
fn compute_relative_dir(file_path: &Path, root_canonical: &Path) -> String {
    let parent = file_path.parent().unwrap_or(Path::new(""));
    let parent_canonical: PathBuf =
        std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf());
    parent_canonical
        .strip_prefix(root_canonical)
        .ok()
        .map(|p| {
            p.components()
                .filter_map(|c| c.as_os_str().to_str())
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default()
}

/// 确保相对路径 "子A/子B" 对应的 folder 链存在；返回最深那层的 folder_id
/// （根层 rel_path="" 直接返回 batch_root_id）。
fn ensure_folder_path(
    db: &Database,
    rel_path: &str,
    batch_root: Option<i64>,
    cache: &mut HashMap<String, Option<i64>>,
) -> Result<Option<i64>, AppError> {
    if let Some(&cached) = cache.get(rel_path) {
        return Ok(cached);
    }

    let parts: Vec<&str> = rel_path.split('/').filter(|s| !s.is_empty()).collect();
    let mut current_parent: Option<i64> = batch_root;
    let mut accumulated = String::new();

    for part in parts {
        if !accumulated.is_empty() {
            accumulated.push('/');
        }
        accumulated.push_str(part);

        if let Some(&cached) = cache.get(&accumulated) {
            current_parent = cached;
            continue;
        }

        let folder_id = get_or_create_folder(db, current_parent, part)?;
        cache.insert(accumulated.clone(), Some(folder_id));
        current_parent = Some(folder_id);
    }

    Ok(current_parent)
}

/// 查找同层同名文件夹；存在则复用，否则创建
fn get_or_create_folder(
    db: &Database,
    parent_id: Option<i64>,
    name: &str,
) -> Result<i64, AppError> {
    if let Some(id) = db.find_folder_by_name(parent_id, name)? {
        return Ok(id);
    }
    let folder = db.create_folder(name, parent_id)?;
    Ok(folder.id)
}

/// 重新打开外部 md 时，笔记标题要不要跟着文件变。返回要写入的新标题；None = 不动。
///
/// 新标题与首次打开同一规则：文件第一个一级标题，没有就用文件名。
/// - 临时编辑的笔记：文件是唯一依据（它不进笔记列表），每次打开都对齐 —— 已经过期的老笔记也能自愈
/// - 正式笔记：只在文件被外部改过（`old_content` 是同步前的正文）时考虑，并且原标题必须本来就是
///   从旧正文自动取的（或就是文件名）。在应用里改的标题不会写回文件，用户手动改过名就保留，
///   不能因为外部文件动了一下就冲掉
fn title_to_sync(
    current_title: &str,
    old_content: Option<&str>,
    new_content: &str,
    file_stem: &str,
    is_scratch: bool,
) -> Option<String> {
    let new_title = extract_title(new_content).unwrap_or_else(|| file_stem.to_string());
    if new_title == current_title {
        return None;
    }
    if is_scratch {
        return Some(new_title);
    }
    let old_auto = extract_title(old_content?).unwrap_or_else(|| file_stem.to_string());
    (current_title == old_auto || current_title == file_stem).then_some(new_title)
}

/// 从 Markdown 内容提取标题（第一个 # 开头的行）
fn extract_title(content: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("# ") {
            let title = trimmed.trim_start_matches('#').trim().to_string();
            if !title.is_empty() {
                return Some(title);
            }
        }
        // 跳过空行和 frontmatter
        if trimmed.is_empty() || trimmed == "---" {
            continue;
        }
        // 非标题非空行，停止查找
        if !trimmed.starts_with('#') && !trimmed.starts_with("---") {
            break;
        }
    }
    None
}

/// 文件路径规范化字符串（大小写+斜杠统一），用于与 DB source_file_path 精确比对
fn canonicalize_path(file_path: &Path) -> String {
    std::fs::canonicalize(file_path)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| file_path.to_string_lossy().into_owned())
}

/// 扫描阶段的去重判定：先读文件内容算 hash，再按 (path) / (title, hash) 查 DB
///
/// 扫描大目录时每个文件都要读一遍；几 KB MD 文件 SHA-256 是毫秒级，可接受。
/// 大文件或海量文件场景再考虑跳过 hash 走仅 path 匹配。
fn detect_existing_match(
    db: &Database,
    file_path: &Path,
    file_stem: &str,
) -> Result<(String, Option<i64>), AppError> {
    let canonical = canonicalize_path(file_path);

    // 先按 path 匹配（最精确，不用读文件）
    if let Some((id, _)) = db.find_active_note_by_source_path(&canonical)? {
        return Ok(("path".to_string(), Some(id)));
    }

    // 按 title + content_hash 兜底
    let content = match read_text_auto_encoding(file_path) {
        Ok(c) => c,
        Err(_) => return Ok(("new".to_string(), None)),
    };
    let title = extract_title(&content).unwrap_or_else(|| file_stem.to_string());
    let hash = sha256_hex(&content);
    if let Some(id) = db.find_active_note_by_title_and_hash(&title, &hash)? {
        return Ok(("fuzzy".to_string(), Some(id)));
    }

    Ok(("new".to_string(), None))
}

/// import 阶段的去重判定：content 已读入内存，避免再读文件
fn detect_existing_match_with_content(
    db: &Database,
    canonical_path: &str,
    title: &str,
    content: &str,
) -> Result<(String, Option<i64>), AppError> {
    if let Some((id, _)) = db.find_active_note_by_source_path(canonical_path)? {
        return Ok(("path".to_string(), Some(id)));
    }
    let hash = sha256_hex(content);
    if let Some(id) = db.find_active_note_by_title_and_hash(title, &hash)? {
        return Ok(("fuzzy".to_string(), Some(id)));
    }
    Ok(("new".to_string(), None))
}

/// #9 Obsidian 导入：从 markdown 正文中提取行内 `#hashtag` 标签。
///
/// 识别规则（与 Obsidian 行为对齐）：
/// - `#` 前面必须是行首或空白字符（避免 `path/#anchor` / `color:#fff` 误识别）
/// - 标签内容支持中英数字 / `_` / `-` / `/`（嵌套用 `/`）
/// - **不能全是数字**（避免 `#123` 这种 markdown 标题或颜色 hex 被误识别）
/// - 必须以**字母**开头（包括汉字）
/// - 跳过代码块（``` ... ```）和行内代码（`...`）里的 `#`
///
/// 返回的 path 形如 `"工作"` 或 `"工作/周报"`，可直接喂给 `get_or_create_tag_path`。
/// 不去重 —— 上层负责。
pub fn extract_inline_hashtags(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fence = false; // ``` 代码块状态
    for raw_line in body.split('\n') {
        let trimmed = raw_line.trim_start();
        // fence 切换（行首三个反引号，允许语言标识）
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        scan_line_hashtags(raw_line, &mut out);
    }
    out
}

/// 扫描一行文本，把 `#tag` 模式提取出来；跳过行内 \`code\` 段
fn scan_line_hashtags(line: &str, out: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    let mut in_inline_code = false;
    let mut prev_is_boundary = true; // 行首视为边界
    while i < bytes.len() {
        let b = bytes[i];
        // 处理行内代码反引号开关（简单匹配，不处理双反引号边界场景）
        if b == b'`' {
            in_inline_code = !in_inline_code;
            prev_is_boundary = false;
            i += 1;
            continue;
        }
        if in_inline_code {
            prev_is_boundary = false;
            i += 1;
            continue;
        }
        if b == b'#' && prev_is_boundary {
            // 找标签字符序列
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && is_tag_char(bytes[end]) {
                end += 1;
            }
            if end > start {
                // 用 char_indices 检查首字符是否字母（不是纯数字）
                let raw = &line[start..end];
                if raw.chars().next().map_or(false, |c| c.is_alphabetic()) {
                    // 去掉前后多余 `/`
                    let clean = raw.trim_matches('/');
                    if !clean.is_empty() {
                        out.push(clean.to_string());
                    }
                }
            }
            i = end.max(i + 1);
            prev_is_boundary = false;
            continue;
        }
        prev_is_boundary = (b as char).is_whitespace();
        i += 1;
    }
}

/// 是否是 hashtag 内容字符。汉字 / 字母 / 数字 / `_` `-` `/` 都接受。
fn is_tag_char(b: u8) -> bool {
    // ASCII 字母数字 + `_-/`
    if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b'/' {
        return true;
    }
    // 非 ASCII 字节（UTF-8 多字节序列开头）认为是合法（汉字等）
    b >= 0x80
}

/// T-009: 遍历时是否应跳过该目录条目
///
/// 跳过：
/// - 任何点开头的目录（`.obsidian` / `.trash` / `.git` / `.DS_Store` …）— 但**根目录本身**
///   即使是 `.foo` 也不跳，因为用户主动选了它
/// - `node_modules`（OB vault 里很少见，但偶尔有人把代码目录混入）
///
/// 文件不在这里过滤；文件层的 `.md` 后缀过滤交给上游 `.filter` 链。
fn should_skip_dir_entry(entry: &walkdir::DirEntry) -> bool {
    if entry.depth() == 0 {
        return false;
    }
    if !entry.file_type().is_dir() {
        return false;
    }
    let name = match entry.file_name().to_str() {
        Some(n) => n,
        None => return false,
    };
    name.starts_with('.') || name == "node_modules"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashtag_basic_extract() {
        let tags = extract_inline_hashtags("今天写了 #工作 和 #学习/英语 笔记");
        assert_eq!(tags, vec!["工作".to_string(), "学习/英语".to_string()]);
    }

    #[test]
    fn hashtag_ignore_pure_number() {
        // #123 / #4 不该被识别（避免误识别 markdown 编号或颜色 hex）
        let tags = extract_inline_hashtags("看看 #123 这条");
        assert!(tags.is_empty());
    }

    #[test]
    fn hashtag_ignore_color_hex_and_anchor() {
        // 紧贴在 `:` `/` 后的 # 不算（行内非空白）
        let tags = extract_inline_hashtags("color:#fff 还有 path/#anchor");
        assert!(tags.is_empty());
    }

    #[test]
    fn hashtag_ignore_in_code_block() {
        // 反引号代码块和行内代码里的 #tag 不识别
        let md = "正文 #正常\n```\n#代码块里的 不算\n```\n再来个 `#行内代码` 也不算\n#后续";
        let tags = extract_inline_hashtags(md);
        assert_eq!(tags, vec!["正常".to_string(), "后续".to_string()]);
    }

    #[test]
    fn hashtag_at_line_start() {
        let tags = extract_inline_hashtags("#行首\n中间 #也行");
        assert_eq!(tags, vec!["行首".to_string(), "也行".to_string()]);
    }

    #[test]
    fn skip_dot_dirs() {
        // 用临时目录构造，避免依赖项目内文件
        let tmp = std::env::temp_dir().join(format!("kb-import-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::create_dir_all(tmp.join(".obsidian")).unwrap();
        std::fs::create_dir_all(tmp.join(".trash")).unwrap();
        std::fs::create_dir_all(tmp.join("regular")).unwrap();
        std::fs::create_dir_all(tmp.join("node_modules")).unwrap();
        std::fs::write(tmp.join(".obsidian/workspace.md"), "x").unwrap();
        std::fs::write(tmp.join(".trash/old.md"), "x").unwrap();
        std::fs::write(tmp.join("regular/keep.md"), "x").unwrap();
        std::fs::write(tmp.join("node_modules/lib.md"), "x").unwrap();
        std::fs::write(tmp.join("root.md"), "x").unwrap();

        let mds: Vec<_> = WalkDir::new(&tmp)
            .into_iter()
            .filter_entry(|e| !should_skip_dir_entry(e))
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.path().file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert!(mds.contains(&"root.md".to_string()));
        assert!(mds.contains(&"keep.md".to_string()));
        assert!(!mds.iter().any(|n| n == "workspace.md"));
        assert!(!mds.iter().any(|n| n == "old.md"));
        assert!(!mds.iter().any(|n| n == "lib.md"));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 建一个"带本地图片的外部 .md"测试现场：图片改写后库里正文 ≠ 磁盘原文，
    /// 正好复现"库里是 asset URL、磁盘是原始链接"这个形态（外链图片同理，但要联网）
    fn single_md_fixture(tag: &str) -> (PathBuf, Database, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "kb_open_md_{}_{}_{}",
            tag,
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::init(dir.join("test.db").to_str().unwrap()).expect("init test db");
        std::fs::write(dir.join("a.png"), b"\x89PNG\r\n\x1a\nfake").unwrap();
        let md = dir.join("doc.md");
        std::fs::write(&md, "# 标题\n\n正文\n\n![图](./a.png)\n").unwrap();
        (dir, db, md)
    }

    #[tokio::test]
    async fn 重复打开未改动的md_不判为外部改过() {
        let (dir, db, md) = single_md_fixture("same");
        let md_str = md.to_str().unwrap();

        let first = ImportService::import_single_markdown(&db, md_str, &dir, false)
            .await
            .unwrap();
        assert!(!first.was_synced);
        // 前提：图片确实被改写了，否则这条用例测不到原来的 bug
        let (_, body) = db
            .find_active_note_by_source_path(
                &std::fs::canonicalize(&md).unwrap().to_string_lossy(),
            )
            .unwrap()
            .unwrap();
        assert!(!body.contains("./a.png"), "本地图片应已改写为 asset URL");

        let second = ImportService::import_single_markdown(&db, md_str, &dir, false)
            .await
            .unwrap();
        assert_eq!(second.note_id, first.note_id);
        assert!(!second.was_synced, "文件没动过，不该再同步一遍");

        // 先关库：Windows 下 test.db 被连接占着时删不掉目录，测试会在 %TEMP% 留垃圾
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 外部改过的md_重新打开会同步() {
        let (dir, db, md) = single_md_fixture("changed");
        let md_str = md.to_str().unwrap();

        let first = ImportService::import_single_markdown(&db, md_str, &dir, false)
            .await
            .unwrap();

        std::fs::write(&md, "# 标题\n\n外部编辑器改过的正文\n").unwrap();
        // mtime 只到秒级：显式拨到 1 分钟后，免得测试跑太快落在同一秒
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&md)
            .unwrap()
            .set_modified(later)
            .unwrap();

        let second = ImportService::import_single_markdown(&db, md_str, &dir, false)
            .await
            .unwrap();
        assert_eq!(second.note_id, first.note_id);
        assert!(second.was_synced);
        let (_, body) = db
            .find_active_note_by_source_path(
                &std::fs::canonicalize(&md).unwrap().to_string_lossy(),
            )
            .unwrap()
            .unwrap();
        assert!(body.contains("外部编辑器改过的正文"));

        // 先关库：Windows 下 test.db 被连接占着时删不掉目录，测试会在 %TEMP% 留垃圾
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 把文件改写成 `content`，并把 mtime 拨到 1 分钟后（mtime 只到秒级，免得和首次打开落在同一秒）
    fn rewrite_later(md: &std::path::Path, content: &str) {
        std::fs::write(md, content).unwrap();
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(md).unwrap().set_modified(later).unwrap();
    }

    /// 用户反馈：临时打开的 md 改了一级标题后再打开，正文是新的、笔记顶上还是第一次打开时的旧标题
    #[tokio::test]
    async fn 外部改了一级标题_重新打开标题跟着变() {
        let (dir, db, md) = single_md_fixture("retitle");
        let md_str = md.to_str().unwrap();
        let first = ImportService::import_single_markdown(&db, md_str, &dir, true).await.unwrap();
        assert_eq!(db.get_note(first.note_id).unwrap().unwrap().title, "标题");

        rewrite_later(&md, "# 新标题\n\n正文\n");
        ImportService::import_single_markdown(&db, md_str, &dir, true).await.unwrap();
        assert_eq!(db.get_note(first.note_id).unwrap().unwrap().title, "新标题");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 已经过期的临时笔记（旧版本只同步了正文）：文件没再改，打开时也要把标题对齐
    #[tokio::test]
    async fn 临时笔记标题过期_文件没改也会对齐() {
        let (dir, db, md) = single_md_fixture("stale");
        let md_str = md.to_str().unwrap();
        let first = ImportService::import_single_markdown(&db, md_str, &dir, true).await.unwrap();
        db.update_note_title(first.note_id, "旧版本留下的旧标题").unwrap();

        let again = ImportService::import_single_markdown(&db, md_str, &dir, true).await.unwrap();
        assert!(!again.was_synced);
        assert_eq!(db.get_note(first.note_id).unwrap().unwrap().title, "标题");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 正式笔记在应用里改过名：外部文件改了也保留用户起的名字（应用里的标题不会写回文件）
    #[tokio::test]
    async fn 正式笔记手动改过名_外部改标题不覆盖() {
        let (dir, db, md) = single_md_fixture("renamed");
        let md_str = md.to_str().unwrap();
        let first = ImportService::import_single_markdown(&db, md_str, &dir, false).await.unwrap();
        db.update_note_title(first.note_id, "我自己起的名字").unwrap();

        rewrite_later(&md, "# 新标题\n\n正文\n");
        let second = ImportService::import_single_markdown(&db, md_str, &dir, false).await.unwrap();
        assert!(second.was_synced);
        assert_eq!(db.get_note(first.note_id).unwrap().unwrap().title, "我自己起的名字");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 正式笔记没改过名：外部改了一级标题就跟着变
    #[tokio::test]
    async fn 正式笔记未改名_外部改标题跟着变() {
        let (dir, db, md) = single_md_fixture("formal");
        let md_str = md.to_str().unwrap();
        let first = ImportService::import_single_markdown(&db, md_str, &dir, false).await.unwrap();

        rewrite_later(&md, "# 新标题\n\n正文\n");
        ImportService::import_single_markdown(&db, md_str, &dir, false).await.unwrap();
        assert_eq!(db.get_note(first.note_id).unwrap().unwrap().title, "新标题");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn title_to_sync_rules() {
        // 正式笔记：原标题是旧正文自动取的 → 跟新；没被外部改过（old_content=None）→ 不动
        assert_eq!(title_to_sync("旧", Some("# 旧\n"), "# 新\n", "doc", false).as_deref(), Some("新"));
        assert_eq!(title_to_sync("旧", None, "# 新\n", "doc", false), None);
        // 原标题是文件名（旧正文没有一级标题）→ 新正文有了一级标题就用它
        assert_eq!(title_to_sync("doc", Some("正文\n"), "# 新\n", "doc", false).as_deref(), Some("新"));
        // 新正文去掉了一级标题 → 退回文件名
        assert_eq!(title_to_sync("旧", Some("# 旧\n"), "正文\n", "doc", false).as_deref(), Some("doc"));
        // 标题本来就一致 → 不写
        assert_eq!(title_to_sync("新", Some("# 旧\n"), "# 新\n", "doc", true), None);
    }

    /// 用户反馈：临时编辑打开 md → 在应用里改完保存（写回原文件）→ 再打开，提示「已根据最新 md 文件同步」，
    /// 其实文件只被我们自己写过
    #[tokio::test]
    async fn 临时编辑改完写回_再打开不判为外部改过() {
        let (dir, db, md) = single_md_fixture("scratch_wb");
        let md_str = md.to_str().unwrap();
        let opened = ImportService::import_single_markdown(&db, md_str, &dir, true).await.unwrap();
        // 等到下一秒再改，保证写回后的 mtime 与首次打开时不同（mtime 只到秒级）
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let (_, body) = db
            .find_active_note_by_source_path(&std::fs::canonicalize(&md).unwrap().to_string_lossy())
            .unwrap()
            .unwrap();
        db.update_note_content(opened.note_id, &format!("{}\n应用里加的一行\n", body)).unwrap();
        crate::services::source_writeback::WriteBackService::write_back(&db, opened.note_id, false).unwrap();

        let again = ImportService::import_single_markdown(&db, md_str, &dir, true).await.unwrap();
        assert!(!again.was_synced, "文件只被本应用写回过，不该判为外部改过");

        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn 打开后写回_图片链接还原成原文写法() {
        let (dir, db, md) = single_md_fixture("writeback");
        let md_str = md.to_str().unwrap();

        let opened = ImportService::import_single_markdown(&db, md_str, &dir, false)
            .await
            .unwrap();
        let r = crate::services::source_writeback::WriteBackService::write_back(
            &db,
            opened.note_id,
            false,
        )
        .unwrap();
        assert!(
            matches!(r, crate::services::source_writeback::WriteBackResult::Ok { assets_copied: 0, .. }),
            "图片应按映射还原，不该再拷一份到 .assets：{:?}",
            r
        );
        let on_disk = std::fs::read_to_string(&md).unwrap();
        assert!(on_disk.contains("![图](./a.png)"), "原文链接被改写了：{}", on_disk);
        assert!(!on_disk.contains("asset.localhost"));

        // 先关库：Windows 下 test.db 被连接占着时删不掉目录，测试会在 %TEMP% 留垃圾
        drop(db);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
