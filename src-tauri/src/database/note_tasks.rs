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
    pub created_at: String,
    pub updated_at: String,
    pub is_daily: bool,
    /// 日记日期 YYYY-MM-DD（非日记为 None）
    pub daily_date: Option<String>,
}

impl Database {
    /// 可见范围与侧栏 / 搜索一致：排除回收站、隐藏笔记（T-003，要输 PIN 才能看）、临时编辑的外部 md；
    /// 加密笔记的 content 只是占位符，白板的 content 是 JSON，都不扫。
    ///
    /// LIKE 只是粗筛（`[ ]` 也可能出现在普通文字里），真正是不是任务由 service 按行判断。
    ///
    /// 顺序：日记按日记日期、其余按创建日期，新的在前。🔴 不能按 updated_at 排：
    /// 在待办里勾一下任务就会改写笔记、刷新 updated_at，整组跳到最上面（QQ 群反馈 2026-12-27）。
    /// 前端还可以切成按修改时间 / 标题排，见 src/lib/noteTasks.ts。
    pub fn list_task_note_candidates(&self) -> Result<Vec<TaskNoteRow>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT id, title, folder_id, content, created_at, updated_at, is_daily, daily_date
             FROM notes
             WHERE is_deleted = 0 AND is_hidden = 0 AND is_scratch = 0 AND is_encrypted = 0
               AND note_type = 'markdown'
               AND (content LIKE '%[ ]%' OR content LIKE '%[x]%' OR content LIKE '%[X]%')
             ORDER BY COALESCE(CASE WHEN is_daily = 1 THEN daily_date END, substr(created_at, 1, 10)) DESC,
                      created_at DESC, id DESC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                Ok(TaskNoteRow {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    folder_id: row.get(2)?,
                    content: row.get(3)?,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                    is_daily: row.get::<_, i64>(6)? != 0,
                    daily_date: row.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidates_sorted_by_daily_or_created_date_not_updated() -> Result<(), AppError> {
        let db = Database::init(":memory:")?;
        {
            let conn = db.conn_lock()?;
            // (标题, 创建时间, 修改时间, 日记日期)
            let rows: [(&str, &str, &str, Option<&str>); 4] = [
                ("日记 12-20（刚勾过任务）", "2026-12-20 08:00:00", "2026-12-27 23:00:00", Some("2026-12-20")),
                ("普通 12-25", "2026-12-25 09:00:00", "2026-12-25 09:00:00", None),
                ("日记 12-24（12-27 补写）", "2026-12-27 07:00:00", "2026-12-26 21:00:00", Some("2026-12-24")),
                ("普通 12-10", "2026-12-10 09:00:00", "2026-12-26 22:00:00", None),
            ];
            for (title, created, updated, daily) in rows {
                conn.execute(
                    "INSERT INTO notes (title, content, is_daily, daily_date, created_at, updated_at)
                     VALUES (?1, '- [ ] x', ?2, ?3, ?4, ?5)",
                    rusqlite::params![title, daily.is_some() as i64, daily, created, updated],
                )?;
            }
        }
        let titles: Vec<String> = db
            .list_task_note_candidates()?
            .into_iter()
            .map(|r| r.title)
            .collect();
        assert_eq!(
            titles,
            ["普通 12-25", "日记 12-24（12-27 补写）", "日记 12-20（刚勾过任务）", "普通 12-10"]
        );
        Ok(())
    }
}
