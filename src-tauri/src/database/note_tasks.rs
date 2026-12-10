//! 「笔记任务」用到的查询：找出正文里可能含 Markdown 任务框（`[ ]` / `[x]`）的笔记。
//! 解析在 services::note_tasks。

use crate::error::AppError;

use super::Database;

/// 一篇候选笔记（正文原样带回，由 service 逐行解析）
#[derive(Debug, Clone)]
pub struct TaskNoteRow {
    pub id: i64,
    pub title: String,
    pub folder_id: Option<i64>,
    pub content: String,
    pub updated_at: String,
    pub is_daily: bool,
}

impl Database {
    /// 可见范围与侧栏 / 搜索一致：排除回收站、隐藏笔记（T-003，要输 PIN 才能看）、临时编辑的外部 md；
    /// 加密笔记的 content 只是占位符，白板的 content 是 JSON，都不扫。
    ///
    /// LIKE 只是粗筛（`[ ]` 也可能出现在普通文字里），真正是不是任务由 service 按行判断。
    pub fn list_task_note_candidates(&self) -> Result<Vec<TaskNoteRow>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT id, title, folder_id, content, updated_at, is_daily
             FROM notes
             WHERE is_deleted = 0 AND is_hidden = 0 AND is_scratch = 0 AND is_encrypted = 0
               AND note_type = 'markdown'
               AND (content LIKE '%[ ]%' OR content LIKE '%[x]%' OR content LIKE '%[X]%')
             ORDER BY updated_at DESC, id DESC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TaskNoteRow {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    folder_id: row.get(2)?,
                    content: row.get(3)?,
                    updated_at: row.get(4)?,
                    is_daily: row.get::<_, i64>(5)? != 0,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}
