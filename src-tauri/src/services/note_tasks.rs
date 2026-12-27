//! 笔记任务：把所有笔记里的 Markdown 任务框（`- [ ] xxx` / `- [x] xxx`）汇总到待办页的「笔记任务」视图。
//!
//! 用户诉求（QQ 群反馈 2026-12-09）：随手在笔记里写 `- [ ]`，待办里能自动看到全部，
//! 不用每次让 AI 去提取。同 Obsidian Tasks / Logseq 的习惯。
//!
//! 设计：
//! - **不建表、不同步**：笔记正文就是唯一真相，每次打开视图现扫（只扫 LIKE 粗筛后的笔记）。
//!   这样外部改了 md、手机同步过来、MCP 写库都自动反映，没有「两份数据对不上」的问题
//! - 勾选 = 改笔记正文里那一行的 `[ ]` ↔ `[x]`，走正常的笔记保存（留快照），
//!   再写回关联的外部 .md（和编辑器保存后的写回同一个入口）
//! - 定位用「行号 + 行文本」双重校验：行号可能因为笔记在别处被改过而错位，
//!   文本对不上就拒绝并让前端刷新，绝不改错行

use serde::Serialize;

use crate::database::Database;
use crate::error::AppError;
use crate::models::NoteInput;
use crate::services::note::NoteService;
use crate::services::source_writeback::{WriteBackResult, WriteBackService};

/// 一行任务的解析结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTask {
    /// 0 起的行号
    pub line: usize,
    pub checked: bool,
    /// 去掉列表符号和任务框后的文字
    pub text: String,
    /// 缩进层级（每 2 个空格 / 1 个 Tab 算一级），子任务用
    pub depth: usize,
    /// `[` 后面那个字符（空格 / x）在这一行里的字节位置
    mark_offset: usize,
}

/// 返回给前端的一条笔记任务
#[derive(Debug, Clone, Serialize)]
pub struct NoteTask {
    pub note_id: i64,
    pub note_title: String,
    pub folder_id: Option<i64>,
    pub is_daily: bool,
    /// 日记日期 YYYY-MM-DD（非日记为 None），排序用
    pub daily_date: Option<String>,
    pub note_created_at: String,
    pub note_updated_at: String,
    pub line: usize,
    pub checked: bool,
    pub text: String,
    pub depth: usize,
}

/// 勾选结果
#[derive(Debug, Clone, Serialize)]
pub struct NoteTaskToggleResult {
    /// 外部 .md 写回情况；None = 这篇笔记没关联外部文件
    pub writeback: Option<WriteBackResult>,
}

// ─── 解析（纯函数，可单测）──────────────────────

/// 解析一行。不是任务返回 None。
///
/// 认：`- [ ] a`、`* [x] a`、`+ [X] a`、`1. [ ] a`、`1) [ ] a`，前面可有缩进；
/// 任务框后必须是空格或行尾（`- [x]y` 不算），文字为空的不算（刚敲出来的空任务）。
fn parse_line(raw: &str, line: usize) -> Option<ParsedTask> {
    let s = raw.strip_suffix('\r').unwrap_or(raw);
    let indent_bytes = s.len() - s.trim_start_matches([' ', '\t']).len();
    let indent_width: usize = s[..indent_bytes]
        .chars()
        .map(|c| if c == '\t' { 4 } else { 1 })
        .sum();
    let rest = &s[indent_bytes..];

    // 列表符号
    let after_marker = if let Some(r) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        r
    } else {
        let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        if digits == 0 || digits > 9 {
            return None;
        }
        let r = &rest[digits..];
        r.strip_prefix(". ").or_else(|| r.strip_prefix(") "))?
    };
    // 列表符号后可能多打了空格
    let after_marker_trim = after_marker.trim_start_matches(' ');

    let mut chars = after_marker_trim.chars();
    if chars.next() != Some('[') {
        return None;
    }
    let mark = chars.next()?;
    let checked = match mark {
        ' ' => false,
        'x' | 'X' => true,
        _ => return None,
    };
    if chars.next() != Some(']') {
        return None;
    }
    let tail = &after_marker_trim[3..];
    if !(tail.is_empty() || tail.starts_with(' ') || tail.starts_with('\t')) {
        return None;
    }
    let text = tail.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let mark_offset = s.len() - after_marker_trim.len() + 1;
    Some(ParsedTask {
        line,
        checked,
        text,
        depth: indent_width / 2,
        mark_offset,
    })
}

/// 是不是围栏代码块的开 / 关行（``` 或 ~~~）
fn fence_of(line: &str) -> Option<&'static str> {
    let t = line.trim_start();
    if t.starts_with("```") {
        Some("```")
    } else if t.starts_with("~~~") {
        Some("~~~")
    } else {
        None
    }
}

/// 解析整篇笔记里的任务。跳过围栏代码块里的（示例代码里的 `- [ ]` 不是任务）。
pub fn parse_tasks(content: &str) -> Vec<ParsedTask> {
    let mut out = Vec::new();
    let mut in_fence: Option<&'static str> = None;
    for (i, raw) in content.split('\n').enumerate() {
        if let Some(f) = fence_of(raw) {
            match in_fence {
                None => in_fence = Some(f),
                Some(open) if open == f => in_fence = None,
                _ => {}
            }
            continue;
        }
        if in_fence.is_some() {
            continue;
        }
        if let Some(t) = parse_line(raw, i) {
            out.push(t);
        }
    }
    out
}

/// 把第 `line` 行的任务框改成 `checked`。
/// `expected_text` 必须和那一行现在的任务文字一致，否则说明笔记在别处改过、行号错位了。
pub fn set_checked(
    content: &str,
    line: usize,
    expected_text: &str,
    checked: bool,
) -> Result<String, AppError> {
    let stale = || AppError::InvalidInput("这条任务所在的笔记刚被修改过，请刷新后再试".into());
    // 行号要和 parse_tasks 的口径一致：代码块里的行不算任务
    let task = parse_tasks(content)
        .into_iter()
        .find(|t| t.line == line)
        .ok_or_else(stale)?;
    if task.text != expected_text.trim() {
        return Err(stale());
    }
    if task.checked == checked {
        return Ok(content.to_string());
    }
    // 找到第 line 行在全文里的起始字节
    let mut start = 0usize;
    for (i, seg) in content.split_inclusive('\n').enumerate() {
        if i == line {
            break;
        }
        start += seg.len();
    }
    let pos = start + task.mark_offset;
    let mut out = String::with_capacity(content.len());
    out.push_str(&content[..pos]);
    out.push(if checked { 'x' } else { ' ' });
    out.push_str(&content[pos + 1..]);
    Ok(out)
}

// ─── 对外 ───────────────────────────────────────

/// 汇总所有笔记里的任务。`include_done = false` 时只要未完成的。
/// 顺序：笔记按日期新的在前（日记用日记日期，其余用创建日期），笔记内按出现顺序。
pub fn list(db: &Database, include_done: bool) -> Result<Vec<NoteTask>, AppError> {
    let mut out = Vec::new();
    for n in db.list_task_note_candidates()? {
        for t in parse_tasks(&n.content) {
            if t.checked && !include_done {
                continue;
            }
            out.push(NoteTask {
                note_id: n.id,
                note_title: n.title.clone(),
                folder_id: n.folder_id,
                is_daily: n.is_daily,
                daily_date: n.daily_date.clone(),
                note_created_at: n.created_at.clone(),
                note_updated_at: n.updated_at.clone(),
                line: t.line,
                checked: t.checked,
                text: t.text,
                depth: t.depth,
            });
        }
    }
    Ok(out)
}

/// 在待办里勾选 / 取消勾选一条笔记任务：改笔记正文 → 保存（留快照）→ 写回外部 .md。
pub fn toggle(
    db: &Database,
    note_id: i64,
    line: usize,
    text: &str,
    checked: bool,
) -> Result<NoteTaskToggleResult, AppError> {
    if db.get_note_is_encrypted(note_id)? {
        return Err(AppError::InvalidInput("加密笔记里的任务请打开笔记后勾选".into()));
    }
    let note = NoteService::get(db, note_id)?;
    let content = set_checked(&note.content, line, text, checked)?;
    if content == note.content {
        return Ok(NoteTaskToggleResult { writeback: None });
    }
    NoteService::update(
        db,
        note_id,
        &NoteInput {
            title: note.title,
            content,
            folder_id: note.folder_id,
        },
    )?;
    // 外部 md 写回：外部文件在应用之外改过时返回 Conflict，交给前端提示用户去笔记里处理，
    // 这里不强制覆盖（会冲掉用户在别的编辑器里的修改）
    let writeback = match WriteBackService::write_back(db, note_id, false) {
        Ok(WriteBackResult::Skipped { .. }) => None,
        Ok(r) => Some(r),
        Err(e) => {
            log::warn!("[note-tasks] 笔记 {} 写回外部文件失败: {}", note_id, e);
            None
        }
    };
    Ok(NoteTaskToggleResult { writeback })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn brief(md: &str) -> Vec<(usize, bool, String, usize)> {
        parse_tasks(md)
            .into_iter()
            .map(|t| (t.line, t.checked, t.text, t.depth))
            .collect()
    }

    #[test]
    fn parses_common_task_syntaxes() {
        let md = "# 标题\n- [ ] 买菜\n* [x] 写周报\n+ [X] 大写也算\n1. [ ] 有序\n2) [ ] 括号有序\n  - [ ] 子任务\n\t- [x] Tab 缩进\n- 普通列表\n- [ ]\n- [x]紧挨着不算\n- [-] 放弃不算\n[ ] 没有列表符号不算";
        assert_eq!(
            brief(md),
            vec![
                (1, false, "买菜".into(), 0),
                (2, true, "写周报".into(), 0),
                (3, true, "大写也算".into(), 0),
                (4, false, "有序".into(), 0),
                (5, false, "括号有序".into(), 0),
                (6, false, "子任务".into(), 1),
                (7, true, "Tab 缩进".into(), 2),
            ]
        );
    }

    #[test]
    fn skips_fenced_code_and_handles_crlf() {
        let md = "- [ ] 真任务\r\n```md\r\n- [ ] 代码里的\r\n```\r\n~~~\r\n- [ ] 也是代码\r\n~~~\r\n- [x] 又一个\r\n";
        assert_eq!(
            brief(md),
            vec![(0, false, "真任务".into(), 0), (7, true, "又一个".into(), 0)]
        );
    }

    #[test]
    fn set_checked_only_touches_the_mark() {
        let md = "前言\r\n- [ ] 买菜\r\n  1. [x] 子项\r\n结尾";
        let a = set_checked(md, 1, "买菜", true).unwrap();
        assert_eq!(a, "前言\r\n- [x] 买菜\r\n  1. [x] 子项\r\n结尾");
        let b = set_checked(&a, 2, "子项", false).unwrap();
        assert_eq!(b, "前言\r\n- [x] 买菜\r\n  1. [ ] 子项\r\n结尾");
        // 已经是目标状态：原样返回
        assert_eq!(set_checked(&b, 1, "买菜", true).unwrap(), b);
    }

    #[test]
    fn set_checked_rejects_stale_line() {
        let md = "- [ ] 甲\n- [ ] 乙\n";
        assert!(set_checked(md, 0, "乙", true).is_err(), "文字对不上");
        assert!(set_checked(md, 5, "甲", true).is_err(), "行号越界");
        assert!(set_checked("```\n- [ ] 甲\n```", 1, "甲", true).is_err(), "代码块里的不能改");
    }

    #[test]
    fn multibyte_text_before_mark_is_safe() {
        // 列表符号后多打了空格、文字是中文
        let md = "-   [ ] 中文任务";
        let t = &parse_tasks(md)[0];
        assert_eq!(t.text, "中文任务");
        assert_eq!(set_checked(md, 0, "中文任务", true).unwrap(), "-   [x] 中文任务");
    }
}
