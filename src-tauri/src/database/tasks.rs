use rusqlite::{params, params_from_iter, Connection, OptionalExtension};

use crate::error::AppError;
use crate::models::{
    CreateTaskInput, Task, TaskLink, TaskLinkInput, TaskQuery, TaskSearchHit, TaskStats,
    UpdateTaskInput,
};

/// 任务状态：未完成
pub const TASK_STATUS_TODO: i32 = 0;
/// 任务状态：已放弃（v1.31 引入）
///
/// 区别于「删除」：放弃的任务留在库里可查、可恢复，但不再出现在待办列表、
/// 不参与提醒、不计入完成率——事情黄了是常态，删掉会丢历史，标记完成会污染统计。
///
/// **不需要 schema 迁移**：status 本来就是 INTEGER，写 2 直接可用。
/// 也几乎不需要改查询：全库的 status 判断都是精确等值（`status = 0` / `status = 1`），
/// 放弃态天然不落进任何一边。
pub const TASK_STATUS_ABANDONED: i32 = 2;

impl super::Database {
    // ─── 查询 ─────────────────────────────────────

    /// 列表（按 priority ASC → due_date NULL LAST → updated_at DESC 排序，附带 links）
    ///
    /// **只返回主任务**（parent_task_id IS NULL）。子任务请通过 `list_subtasks(parent_id)`
    /// 单独取。每行附带 subtask_done / subtask_total（LEFT JOIN 子查询统计）。
    pub fn list_tasks(&self, query: TaskQuery) -> Result<Vec<Task>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;

        // 主任务过滤永远生效（子任务列表走 list_subtasks）；v43：始终过滤软删墓碑
        let mut where_clauses: Vec<String> = vec![
            "t.parent_task_id IS NULL".into(),
            "t.is_deleted = 0".into(),
        ];
        let mut binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(s) = query.status {
            where_clauses.push("t.status = ?".into());
            binds.push(Box::new(s));
        }
        if let Some(p) = query.priority {
            where_clauses.push("t.priority = ?".into());
            binds.push(Box::new(p));
        }
        if let Some(k) = query.keyword.as_ref().and_then(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| format!("%{}%", t))
        }) {
            where_clauses.push("(t.title LIKE ? OR IFNULL(t.description, '') LIKE ?)".into());
            binds.push(Box::new(k.clone()));
            binds.push(Box::new(k));
        }
        // 分类筛选：category_id 优先；否则看 uncategorized
        if let Some(cid) = query.category_id {
            // v66 多级分类：点父分类时连同所有子孙分类下的待办一起列出
            where_clauses.push(
                "t.category_id IN (
                    WITH RECURSIVE sub(id) AS (
                        SELECT ?
                        UNION
                        SELECT c.id FROM task_categories c JOIN sub ON c.parent_id = sub.id
                    )
                    SELECT id FROM sub
                )"
                .into(),
            );
            binds.push(Box::new(cid));
        } else if query.uncategorized.unwrap_or(false) {
            where_clauses.push("t.category_id IS NULL".into());
        }
        // 日记页「当天待办」。due_date / completed_at 可能带时分，取前 10 位比日期
        if let Some(day) = query.day.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            // 时间段任务（有开始日）覆盖这一天且未完成 → 也算「当天待办」：上周开始、下周结束的任务，
            // 今天的桌面便签 / 日记都该列出来（用户反馈：只显示今天截止的和逾期的）
            let mut cond = "substr(t.due_date, 1, 10) = ? OR substr(t.completed_at, 1, 10) = ?
                 OR (t.status = 0 AND t.start_date IS NOT NULL
                     AND substr(t.start_date, 1, 10) <= ? AND substr(t.due_date, 1, 10) > ?)"
                .to_string();
            for _ in 0..4 {
                binds.push(Box::new(day.to_string()));
            }
            if query.include_overdue.unwrap_or(false) {
                cond.push_str(" OR (t.status = 0 AND substr(t.due_date, 1, 10) < ?)");
                binds.push(Box::new(day.to_string()));
            }
            where_clauses.push(format!("({})", cond));
            where_clauses.push(format!("t.status != {}", TASK_STATUS_ABANDONED));
        }
        let where_sql = format!("WHERE {}", where_clauses.join(" AND "));

        // LEFT JOIN 子查询：每个主任务的子任务完成数 / 总数
        let sql = format!(
            "SELECT t.id, t.title, t.description, t.priority, t.important, t.status, t.due_date,
                    t.completed_at, t.created_at, t.updated_at, t.remind_before_minutes, t.reminded_at,
                    t.repeat_kind, t.repeat_interval, t.repeat_weekdays, t.repeat_until,
                    t.repeat_count, t.repeat_done_count, t.source_batch_id, t.category_id,
                    t.parent_task_id, t.kanban_stage, t.project_id, t.start_date,
                    t.stable_uuid, t.is_deleted,
                    COALESCE(s.done, 0)  AS subtask_done,
                    COALESCE(s.total, 0) AS subtask_total,
                    (SELECT COUNT(*) FROM task_attachments a WHERE a.task_id = t.id) AS attachment_count,
                    t.snooze_until
             FROM tasks t
             LEFT JOIN (
                 SELECT parent_task_id,
                        SUM(CASE WHEN status = 1 THEN 1 ELSE 0 END) AS done,
                        COUNT(*) AS total
                 FROM tasks
                 WHERE parent_task_id IS NOT NULL AND is_deleted = 0
                 GROUP BY parent_task_id
             ) s ON s.parent_task_id = t.id
             {}
             ORDER BY t.status ASC,
                      t.priority ASC,
                      (t.due_date IS NULL) ASC,
                      t.due_date ASC,
                      t.updated_at DESC",
            where_sql,
        );

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(binds.iter().map(|b| b.as_ref())), |row| {
                Ok(Task {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    description: row.get(2)?,
                    priority: row.get(3)?,
                    important: row.get::<_, i32>(4)? != 0,
                    status: row.get(5)?,
                    due_date: row.get(6)?,
                    completed_at: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                    remind_before_minutes: row.get(10)?,
                    reminded_at: row.get(11)?,
                    repeat_kind: row.get(12)?,
                    repeat_interval: row.get(13)?,
                    repeat_weekdays: row.get(14)?,
                    repeat_until: row.get(15)?,
                    repeat_count: row.get(16)?,
                    repeat_done_count: row.get(17)?,
                    source_batch_id: row.get(18)?,
                    category_id: row.get(19)?,
                    parent_task_id: row.get(20)?,
                    kanban_stage: row.get(21)?,
                    project_id: row.get(22)?,
                    start_date: row.get(23)?,
                    stable_uuid: row.get(24)?,
                    is_deleted: row.get::<_, i32>(25)? != 0,
                    subtask_done: row.get(26)?,
                    subtask_total: row.get(27)?,
                    attachment_count: row.get(28)?,
                    snooze_until: row.get(29)?,
                    links: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        drop(stmt);

        // 批量拉 links，避免 N+1
        let mut tasks = rows;
        if !tasks.is_empty() {
            let ids: Vec<String> = tasks.iter().map(|t| t.id.to_string()).collect();
            let placeholders = vec!["?"; ids.len()].join(",");
            let sql = format!(
                "SELECT id, task_id, kind, target, label
                 FROM task_links WHERE task_id IN ({}) ORDER BY id",
                placeholders,
            );
            let mut stmt = conn.prepare(&sql)?;
            let link_iter = stmt.query_map(params_from_iter(&ids), |row| {
                Ok(TaskLink {
                    id: row.get(0)?,
                    task_id: row.get(1)?,
                    kind: row.get(2)?,
                    target: row.get(3)?,
                    label: row.get(4)?,
                })
            })?;
            for link in link_iter {
                let link = link?;
                if let Some(t) = tasks.iter_mut().find(|t| t.id == link.task_id) {
                    t.links.push(link);
                }
            }
        }

        Ok(tasks)
    }

    pub fn get_task(&self, id: i64) -> Result<Option<Task>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;

        // SELECT 必须包含 20 列以对齐下方 row.get(0..=19)。
        // 历史教训 1：缺 source_batch_id 时 row.get(18)? 抛 InvalidColumnIndex。
        // 历史教训 2：v30 加 category_id 后这里漏改，导致搜索点中跳详情时永远报"任务不存在"。
        // 改用 .optional()? 而不是 .ok() —— "无行" 仍是 Ok(None)，但 SQL 错误（缺列/类型转换失败）
        // 会被原样向上抛，避免静默吞掉问题、误导前端。
        let task: Option<Task> = conn
            .query_row(
                "SELECT t.id, t.title, t.description, t.priority, t.important, t.status, t.due_date,
                        t.completed_at, t.created_at, t.updated_at, t.remind_before_minutes, t.reminded_at,
                        t.repeat_kind, t.repeat_interval, t.repeat_weekdays, t.repeat_until,
                        t.repeat_count, t.repeat_done_count, t.source_batch_id, t.category_id,
                        t.parent_task_id, t.kanban_stage, t.project_id, t.start_date,
                        t.stable_uuid, t.is_deleted,
                        COALESCE((SELECT SUM(CASE WHEN status = 1 THEN 1 ELSE 0 END)
                                  FROM tasks WHERE parent_task_id = t.id AND is_deleted = 0), 0) AS subtask_done,
                        COALESCE((SELECT COUNT(*) FROM tasks WHERE parent_task_id = t.id AND is_deleted = 0), 0) AS subtask_total,
                        (SELECT COUNT(*) FROM task_attachments a WHERE a.task_id = t.id) AS attachment_count,
                        t.snooze_until
                 FROM tasks t WHERE t.id = ?1 AND t.is_deleted = 0",
                params![id],
                |row| {
                    Ok(Task {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        description: row.get(2)?,
                        priority: row.get(3)?,
                        important: row.get::<_, i32>(4)? != 0,
                        status: row.get(5)?,
                        due_date: row.get(6)?,
                        completed_at: row.get(7)?,
                        created_at: row.get(8)?,
                        updated_at: row.get(9)?,
                        remind_before_minutes: row.get(10)?,
                        reminded_at: row.get(11)?,
                        repeat_kind: row.get(12)?,
                        repeat_interval: row.get(13)?,
                        repeat_weekdays: row.get(14)?,
                        repeat_until: row.get(15)?,
                        repeat_count: row.get(16)?,
                        repeat_done_count: row.get(17)?,
                        source_batch_id: row.get(18)?,
                        category_id: row.get(19)?,
                        parent_task_id: row.get(20)?,
                        kanban_stage: row.get(21)?,
                        project_id: row.get(22)?,
                        start_date: row.get(23)?,
                        stable_uuid: row.get(24)?,
                        is_deleted: row.get::<_, i32>(25)? != 0,
                        subtask_done: row.get(26)?,
                        subtask_total: row.get(27)?,
                        attachment_count: row.get(28)?,
                        snooze_until: row.get(29)?,
                        links: Vec::new(),
                    })
                },
            )
            .optional()?;

        let Some(mut task) = task else {
            return Ok(None);
        };

        let mut stmt = conn.prepare(
            "SELECT id, task_id, kind, target, label
             FROM task_links WHERE task_id = ?1 ORDER BY id",
        )?;
        task.links = stmt
            .query_map(params![id], |row| {
                Ok(TaskLink {
                    id: row.get(0)?,
                    task_id: row.get(1)?,
                    kind: row.get(2)?,
                    target: row.get(3)?,
                    label: row.get(4)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;

        Ok(Some(task))
    }

    /// 列出某主任务的子任务（按创建时间正序，符合"步骤"语义）
    ///
    /// 与 list_tasks 的区别：list_tasks 只返回 parent_task_id IS NULL 的主任务；
    /// 这里专门返回某 parent_id 的所有子任务。子任务自身的 subtask_done/total
    /// 都会查为 0（避免无意义的递归统计 + UI 也只展示一层）。
    pub fn list_subtasks(&self, parent_id: i64) -> Result<Vec<Task>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;

        let mut stmt = conn.prepare(
            "SELECT id, title, description, priority, important, status, due_date,
                    completed_at, created_at, updated_at, remind_before_minutes, reminded_at,
                    repeat_kind, repeat_interval, repeat_weekdays, repeat_until,
                    repeat_count, repeat_done_count, source_batch_id, category_id,
                    parent_task_id, kanban_stage, project_id, start_date,
                    stable_uuid, is_deleted,
                    (SELECT COUNT(*) FROM task_attachments a WHERE a.task_id = tasks.id) AS attachment_count,
                    snooze_until
             FROM tasks WHERE parent_task_id = ?1 AND is_deleted = 0
             ORDER BY status ASC, created_at ASC, id ASC",
        )?;
        let rows = stmt
            .query_map(params![parent_id], |row| {
                Ok(Task {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    description: row.get(2)?,
                    priority: row.get(3)?,
                    important: row.get::<_, i32>(4)? != 0,
                    status: row.get(5)?,
                    due_date: row.get(6)?,
                    completed_at: row.get(7)?,
                    created_at: row.get(8)?,
                    updated_at: row.get(9)?,
                    remind_before_minutes: row.get(10)?,
                    reminded_at: row.get(11)?,
                    repeat_kind: row.get(12)?,
                    repeat_interval: row.get(13)?,
                    repeat_weekdays: row.get(14)?,
                    repeat_until: row.get(15)?,
                    repeat_count: row.get(16)?,
                    repeat_done_count: row.get(17)?,
                    source_batch_id: row.get(18)?,
                    category_id: row.get(19)?,
                    parent_task_id: row.get(20)?,
                    kanban_stage: row.get(21)?,
                    project_id: row.get(22)?,
                    start_date: row.get(23)?,
                    stable_uuid: row.get(24)?,
                    is_deleted: row.get::<_, i32>(25)? != 0,
                    subtask_done: 0,
                    subtask_total: 0,
                    attachment_count: row.get(26)?,
                    snooze_until: row.get(27)?,
                    links: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 顶栏 Ctrl+K 搜索：按 title / description LIKE，未完成优先，高优先级靠前
    ///
    /// 只走简单 LIKE（不接 FTS5），原因：tasks 数据量小（用户级，几百条封顶），
    /// 索引收益不抵复杂度；未来如要全文 + 排名再切。
    pub fn search_tasks(
        &self,
        keyword: &str,
        limit: usize,
    ) -> Result<Vec<TaskSearchHit>, AppError> {
        let kw = keyword.trim();
        if kw.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let pattern = format!("%{}%", kw);
        let mut stmt = conn.prepare(
            "SELECT id, title, IFNULL(description, ''), status, priority, due_date
             FROM tasks
             WHERE title LIKE ?1 OR IFNULL(description, '') LIKE ?1
             ORDER BY status ASC, priority ASC,
                      (due_date IS NULL) ASC, due_date ASC,
                      updated_at DESC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(rusqlite::params![pattern, limit as i64], |row| {
                let description: String = row.get(2)?;
                Ok(TaskSearchHit {
                    id: row.get(0)?,
                    title: row.get(1)?,
                    snippet: description,
                    status: row.get(3)?,
                    priority: row.get(4)?,
                    due_date: row.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    // ─── 写操作 ────────────────────────────────

    /// 创建任务（含关联）
    pub fn create_task(&self, input: CreateTaskInput) -> Result<i64, AppError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let tx = conn.transaction()?;
        let kind = input
            .repeat_kind
            .as_deref()
            .filter(|k| !k.is_empty())
            .unwrap_or("none")
            .to_string();
        let interval = input.repeat_interval.unwrap_or(1).max(1);
        let uuid = uuid::Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO tasks (title, description, priority, important, due_date,
                                remind_before_minutes, repeat_kind, repeat_interval,
                                repeat_weekdays, repeat_until, repeat_count,
                                source_batch_id, category_id, parent_task_id,
                                project_id, start_date, stable_uuid)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                input.title,
                input.description,
                input.priority.unwrap_or(1),
                if input.important.unwrap_or(false) {
                    1
                } else {
                    0
                },
                input.due_date,
                input.remind_before_minutes,
                kind,
                interval,
                input.repeat_weekdays,
                input.repeat_until,
                input.repeat_count,
                input.source_batch_id,
                input.category_id,
                input.parent_task_id,
                input.project_id,
                input.start_date,
                uuid,
            ],
        )?;
        let task_id = tx.last_insert_rowid();

        if let Some(links) = input.links {
            for l in links {
                insert_link(&tx, task_id, &l)?;
            }
        }
        tx.commit()?;
        Ok(task_id)
    }

    pub fn update_task(&self, id: i64, input: UpdateTaskInput) -> Result<bool, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;

        let mut sets: Vec<&'static str> = Vec::new();
        let mut binds: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

        if let Some(t) = input.title {
            sets.push("title = ?");
            binds.push(Box::new(t));
        }
        if let Some(d) = input.description {
            sets.push("description = ?");
            binds.push(Box::new(d));
        }
        if let Some(p) = input.priority {
            sets.push("priority = ?");
            binds.push(Box::new(p));
        }
        if let Some(imp) = input.important {
            sets.push("important = ?");
            binds.push(Box::new(if imp { 1 } else { 0 }));
        }
        if input.clear_due_date.unwrap_or(false) {
            sets.push("due_date = NULL");
            // 清空截止时间时一并清掉提醒已触发标记，避免复用时卡住
            sets.push("reminded_at = NULL");
            sets.push("snooze_until = NULL");
        } else if let Some(dd) = input.due_date {
            sets.push("due_date = ?");
            binds.push(Box::new(dd));
            // 截止时间变更也重置提醒触发标记；旧的稍后提醒作废，按新截止重新算
            sets.push("reminded_at = NULL");
            sets.push("snooze_until = NULL");
        }
        if input.clear_remind_before_minutes.unwrap_or(false) {
            sets.push("remind_before_minutes = NULL");
        } else if let Some(rm) = input.remind_before_minutes {
            sets.push("remind_before_minutes = ?");
            binds.push(Box::new(rm));
            // 改动提醒时机时重置已触发，使新设置立即生效
            sets.push("reminded_at = NULL");
            sets.push("snooze_until = NULL");
        }
        // ─── 循环规则 ─────────────────────────────
        if let Some(k) = input.repeat_kind.as_ref() {
            sets.push("repeat_kind = ?");
            binds.push(Box::new(k.clone()));
            // 关闭循环时重置已触发次数
            if k == "none" {
                sets.push("repeat_done_count = 0");
            }
        }
        if let Some(iv) = input.repeat_interval {
            sets.push("repeat_interval = ?");
            binds.push(Box::new(iv.max(1)));
        }
        if input.clear_repeat_weekdays.unwrap_or(false) {
            sets.push("repeat_weekdays = NULL");
        } else if let Some(w) = input.repeat_weekdays.as_ref() {
            sets.push("repeat_weekdays = ?");
            binds.push(Box::new(w.clone()));
        }
        if input.clear_repeat_until.unwrap_or(false) {
            sets.push("repeat_until = NULL");
        } else if let Some(u) = input.repeat_until.as_ref() {
            sets.push("repeat_until = ?");
            binds.push(Box::new(u.clone()));
        }
        if input.clear_repeat_count.unwrap_or(false) {
            sets.push("repeat_count = NULL");
            sets.push("repeat_done_count = 0");
        } else if let Some(c) = input.repeat_count {
            sets.push("repeat_count = ?");
            binds.push(Box::new(c));
        }
        // ─── 分类 ─────────────────────────────────
        if input.clear_category_id.unwrap_or(false) {
            sets.push("category_id = NULL");
        } else if let Some(cid) = input.category_id {
            sets.push("category_id = ?");
            binds.push(Box::new(cid));
        }
        // ─── 项目（v41） ─────────────────────────────
        if input.clear_project_id.unwrap_or(false) {
            sets.push("project_id = NULL");
        } else if let Some(pid) = input.project_id {
            sets.push("project_id = ?");
            binds.push(Box::new(pid));
        }
        // ─── 甘特图开始日期（v41） ────────────────────
        if input.clear_start_date.unwrap_or(false) {
            sets.push("start_date = NULL");
        } else if let Some(sd) = input.start_date {
            sets.push("start_date = ?");
            binds.push(Box::new(sd));
        }
        if sets.is_empty() {
            return Ok(false);
        }
        sets.push("updated_at = datetime('now','localtime')");
        let sql = format!("UPDATE tasks SET {} WHERE id = ?", sets.join(", "));
        binds.push(Box::new(id));

        let affected = conn.execute(&sql, params_from_iter(binds.iter().map(|b| b.as_ref())))?;
        Ok(affected > 0)
    }

    /// 推进循环任务到下一次：更新 due_date、清 reminded_at、写 repeat_done_count。
    ///
    /// - `next_due = Some(...)`：保留未完成状态，仅移动截止时间，等下次到点
    /// - `next_due = None`：循环已结束，自动把任务标记完成
    pub fn advance_task_recurrence(
        &self,
        id: i64,
        next_due: Option<String>,
        new_done_count: i32,
    ) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        match next_due {
            Some(due) => {
                conn.execute(
                    "UPDATE tasks
                        SET due_date = ?1,
                            reminded_at = NULL,
                            snooze_until = NULL,
                            repeat_done_count = ?2,
                            updated_at = datetime('now','localtime')
                      WHERE id = ?3",
                    params![due, new_done_count, id],
                )?;
            }
            None => {
                // 循环结束：置为已完成，关闭循环，停止再次调度
                conn.execute(
                    "UPDATE tasks
                        SET status = 1,
                            completed_at = datetime('now','localtime'),
                            reminded_at = datetime('now','localtime'),
                            snooze_until = NULL,
                            repeat_done_count = ?1,
                            repeat_kind = 'none',
                            updated_at = datetime('now','localtime')
                      WHERE id = ?2",
                    params![new_done_count, id],
                )?;
            }
        }
        Ok(())
    }

    /// 切换完成状态：返回新状态（0/1）
    ///
    /// 与 kanban_stage 双向同步：
    /// - 切到 status=1：kanban_stage → 'done'
    /// - 切到 status=0：若当前 stage='done' 则回 'todo'；否则保持（用户可能特意停在 'doing'）
    pub fn toggle_task_status(&self, id: i64) -> Result<i32, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let current: i32 = conn.query_row(
            "SELECT status FROM tasks WHERE id = ?1",
            params![id],
            |row| row.get(0),
        )?;
        // status=2（已放弃）不参与勾选切换：勾一下就变"未完成"会让用户莫名其妙地
        // 把放弃的任务捞回待办列表。放弃 → 未完成只能走显式的「恢复」。
        if current == TASK_STATUS_ABANDONED {
            return Ok(TASK_STATUS_ABANDONED);
        }
        let next = if current == 0 { 1 } else { 0 };
        if next == 1 {
            conn.execute(
                "UPDATE tasks SET status = 1, completed_at = datetime('now','localtime'),
                                    kanban_stage = 'done', snooze_until = NULL,
                                    updated_at = datetime('now','localtime') WHERE id = ?1",
                params![id],
            )?;
        } else {
            // 仅当当前 stage='done' 才回 'todo'；用户已经手动放在 'doing' 列时尊重选择
            conn.execute(
                "UPDATE tasks
                 SET status = 0,
                     completed_at = NULL,
                     snooze_until = NULL,
                     kanban_stage = CASE WHEN kanban_stage = 'done' THEN 'todo' ELSE kanban_stage END,
                     updated_at = datetime('now','localtime')
                 WHERE id = ?1",
                params![id],
            )?;
        }
        Ok(next)
    }

    /// 放弃任务（status → 2）。
    ///
    /// 看板列一并归位到 'todo'：放弃的事不该继续占着「进行中」列。
    /// completed_at 清空——它是"完成时刻"，放弃不是完成，留着会让导出/统计误读。
    /// 同时清 reminded_at 无意义（status=2 已经不进提醒扫描），故不动。
    ///
    /// 已完成的任务也允许放弃（比如事后发现那次"完成"其实作废了）。
    pub fn abandon_task(&self, id: i64) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let affected = conn.execute(
            "UPDATE tasks
                SET status = ?2,
                    completed_at = NULL,
                    kanban_stage = 'todo',
                    updated_at = datetime('now','localtime')
              WHERE id = ?1 AND is_deleted = 0",
            params![id, TASK_STATUS_ABANDONED],
        )?;
        if affected == 0 {
            return Err(AppError::NotFound(format!("任务 {} 不存在", id)));
        }
        Ok(())
    }

    /// 恢复已放弃的任务（status → 0，回到未完成）。
    ///
    /// 只对放弃态生效：对未完成 / 已完成的任务调用是无操作（返回 Ok），
    /// 避免误把已完成任务"恢复"成未完成。
    pub fn restore_abandoned_task(&self, id: i64) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        conn.execute(
            "UPDATE tasks
                SET status = ?2,
                    updated_at = datetime('now','localtime')
              WHERE id = ?1 AND status = ?3 AND is_deleted = 0",
            params![id, TASK_STATUS_TODO, TASK_STATUS_ABANDONED],
        )?;
        Ok(())
    }

    /// 设置任务的看板阶段（'todo' / 'doing' / 'done'）；同步 status / completed_at。
    ///
    /// - stage='done'  → status=1 + completed_at=now
    /// - stage='todo'  → status=0 + completed_at=NULL
    /// - stage='doing' → status=0 + completed_at=NULL（"进行中"语义视为未完成）
    ///
    /// 调用方负责校验 stage 取值，DAO 不重复校验。
    pub fn set_task_kanban_stage(
        &self,
        id: i64,
        stage: &str,
    ) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let affected = if stage == "done" {
            conn.execute(
                "UPDATE tasks
                 SET kanban_stage = 'done',
                     status = 1,
                     completed_at = datetime('now','localtime'),
                     updated_at = datetime('now','localtime')
                 WHERE id = ?1",
                params![id],
            )?
        } else {
            conn.execute(
                "UPDATE tasks
                 SET kanban_stage = ?1,
                     status = 0,
                     completed_at = NULL,
                     updated_at = datetime('now','localtime')
                 WHERE id = ?2",
                params![stage, id],
            )?
        };
        if affected == 0 {
            return Err(AppError::NotFound(format!("任务 {} 不存在", id)));
        }
        Ok(())
    }

    /// 删除任务（v43 改为软删 tombstone，让跨端 manifest 也能感知）。
    /// task_links 保留不动 —— 复活时还能继续用；GC 由后续逻辑负责。
    pub fn delete_task(&self, id: i64) -> Result<bool, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let affected = conn.execute(
            "UPDATE tasks SET is_deleted = 1,
                              updated_at = datetime('now','localtime')
             WHERE id = ?1 AND is_deleted = 0",
            params![id],
        )?;
        Ok(affected > 0)
    }

    /// 批量删除任务（多选场景）。v43 起也走软删 tombstone。
    /// 返回实际删除条数；空 ids 返回 0。
    pub fn delete_tasks_by_ids(&self, ids: &[i64]) -> Result<usize, AppError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "UPDATE tasks SET is_deleted = 1,
                              updated_at = datetime('now','localtime')
             WHERE id IN ({}) AND is_deleted = 0",
            placeholders
        );
        let affected = conn.execute(&sql, rusqlite::params_from_iter(ids))?;
        Ok(affected)
    }

    /// 撤销删除：把刚打上 tombstone 的任务恢复回来（删除提示条里的「撤销」用）。
    /// 刷新 updated_at，让同步端把「复活」当成一次新修改传出去，不会被旧 tombstone 盖回。
    /// 只动 is_deleted = 1 的行；返回实际恢复条数。
    pub fn restore_tasks_by_ids(&self, ids: &[i64]) -> Result<usize, AppError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "UPDATE tasks SET is_deleted = 0,
                              updated_at = datetime('now','localtime')
             WHERE id IN ({}) AND is_deleted = 1",
            placeholders
        );
        let affected = conn.execute(&sql, rusqlite::params_from_iter(ids))?;
        Ok(affected)
    }

    /// 批量标记任务为已完成（多选场景）。循环任务也直接置为完成态，不推进周期。
    /// 返回实际更新条数。
    pub fn complete_tasks_by_ids(&self, ids: &[i64]) -> Result<usize, AppError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let placeholders = vec!["?"; ids.len()].join(",");
        let sql = format!(
            "UPDATE tasks
                SET status = 1,
                    completed_at = datetime('now','localtime'),
                    updated_at = datetime('now','localtime')
              WHERE id IN ({}) AND status = 0",
            placeholders
        );
        let affected = conn.execute(&sql, rusqlite::params_from_iter(ids))?;
        Ok(affected)
    }

    // ─── 关联（task_links）────────────────────

    pub fn add_task_link(&self, task_id: i64, input: TaskLinkInput) -> Result<i64, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        insert_link(&conn, task_id, &input)?;
        Ok(conn.last_insert_rowid())
    }

    pub fn remove_task_link(&self, link_id: i64) -> Result<bool, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let affected = conn.execute("DELETE FROM task_links WHERE id = ?1", params![link_id])?;
        Ok(affected > 0)
    }

    // ─── 提醒调度 ─────────────────────────────

    /// 捞出所有"到提醒点了但还没提醒过"的未完成任务。
    ///
    /// 条件：status=0 AND reminded_at IS NULL AND now >= 提醒时刻；
    /// 提醒时刻 = snooze_until（稍后提醒中）或 due_datetime - remind_before_minutes 分钟
    ///
    /// 纯日期 due_date 的提醒基准时刻由 `all_day_base_time` 参数指定，
    /// 格式 'HH:MM:SS'（如 "09:00:00"）。对齐 Apple Reminders / MS To Do 的默认 09:00。
    pub fn list_due_reminders(&self, all_day_base_time: &str) -> Result<Vec<Task>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;

        // SELECT 列必须与下方 row.get(N) 索引严格对齐。
        // 历史教训：
        // - v30 加 category_id 字段时漏改 SELECT，导致 row.get(19)? 抛 InvalidColumnIndex
        // - v32 加 parent_task_id 字段时同样漏改，符号继续退化为"reminder tick 每秒报错"
        // 修复：补齐 category_id + parent_task_id 两列。
        //
        // 子任务提醒：早期这里带 `AND parent_task_id IS NULL`（子任务不提醒，跟随主任务），
        // 但 `peek_next_due_at` 从来没有这个条件 —— 两处口径不一致会让调度器被一条
        // 子任务的时刻唤醒，醒来却查不到任何待提醒任务，随即按同一个（已过期的）时刻
        // 重新入睡，形成空转。子任务支持单独设时间后（滴答清单同款），改为两处都不过滤：
        // 没设 remind_before_minutes 的子任务本来就不会命中，老数据零影响。
        //
        // v67 稍后提醒：snooze_until 非空时以它为准（优先于「截止 - 提前量」），
        // 口径写在 REMIND_AT_SQL / REMINDABLE_SQL 里，与 peek_next_due_at 共用。
        let sql = format!(
            "
            SELECT id, title, description, priority, important, status, due_date,
                   completed_at, created_at, updated_at, remind_before_minutes, reminded_at,
                   repeat_kind, repeat_interval, repeat_weekdays, repeat_until,
                   repeat_count, repeat_done_count, source_batch_id, category_id, parent_task_id,
                   snooze_until
            FROM tasks
            WHERE status = 0
              AND is_deleted = 0
              AND reminded_at IS NULL
              AND {REMINDABLE_SQL}
              AND {REMIND_AT_SQL} <= datetime('now','localtime')
        "
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![all_day_base_time], map_reminder_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 列出「有提醒的未完成循环任务」（不管这一次提醒过没有）。
    ///
    /// 调度器用它处理「用户一直没理会」的循环任务：下一次的提醒时刻到了，就把任务滚到
    /// 最近一次已到点的那一次再提醒（见 `services::tasks::roll_missed_recurrence`）。
    /// 正在稍后提醒中的不算 —— 用户已经表态「等会儿再说」，别把它滚走。
    pub fn list_recurring_reminder_tasks(&self) -> Result<Vec<Task>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT id, title, description, priority, important, status, due_date,
                    completed_at, created_at, updated_at, remind_before_minutes, reminded_at,
                    repeat_kind, repeat_interval, repeat_weekdays, repeat_until,
                    repeat_count, repeat_done_count, source_batch_id, category_id, parent_task_id,
                    snooze_until
             FROM tasks
             WHERE status = 0
               AND is_deleted = 0
               AND repeat_kind <> 'none'
               AND due_date IS NOT NULL
               AND remind_before_minutes IS NOT NULL
               AND snooze_until IS NULL",
        )?;
        let rows = stmt
            .query_map([], map_reminder_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

/// 一条任务「该提醒的时刻」：稍后提醒中取 snooze_until，否则 = 截止 - 提前量。
/// 纯日期截止用 ?1（全天任务基准时刻 'HH:MM:SS'）补成时刻。
const REMIND_AT_SQL: &str = "COALESCE(
                    snooze_until,
                    datetime(
                        CASE WHEN LENGTH(due_date) <= 10
                             THEN due_date || ' ' || ?1
                             ELSE due_date END,
                        '-' || remind_before_minutes || ' minutes'))";

/// 「可能需要提醒」的口径：正在稍后提醒，或者既有截止又设了提前量。
const REMINDABLE_SQL: &str =
    "(snooze_until IS NOT NULL OR (due_date IS NOT NULL AND remind_before_minutes IS NOT NULL))";

/// 提醒相关查询的行映射（SELECT 列顺序见 list_due_reminders）。
fn map_reminder_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        title: row.get(1)?,
        description: row.get(2)?,
        priority: row.get(3)?,
        important: row.get::<_, i32>(4)? != 0,
        status: row.get(5)?,
        due_date: row.get(6)?,
        completed_at: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
        remind_before_minutes: row.get(10)?,
        reminded_at: row.get(11)?,
        repeat_kind: row.get(12)?,
        repeat_interval: row.get(13)?,
        repeat_weekdays: row.get(14)?,
        repeat_until: row.get(15)?,
        repeat_count: row.get(16)?,
        repeat_done_count: row.get(17)?,
        source_batch_id: row.get(18)?,
        category_id: row.get(19)?,
        parent_task_id: row.get(20)?,
        // 提醒扫描内部不关心这些字段，用默认值占位
        kanban_stage: "todo".to_string(),
        project_id: None,
        start_date: None,
        stable_uuid: None,
        is_deleted: false,
        subtask_done: 0,
        subtask_total: 0,
        attachment_count: 0,
        snooze_until: row.get(21)?,
        links: Vec::new(),
    })
}

impl super::Database {
    /// 查最早一条「待提醒」任务的 effective_remind_at（含已逾期的）。
    /// 返回字符串 'YYYY-MM-DD HH:MM:SS'（local），无待提醒任务时返回 None。
    /// 调度器据此 sleep_until 精准触发，避免轮询空跑。
    pub fn peek_next_due_at(&self, all_day_base_time: &str) -> Result<Option<String>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        // 口径必须与 list_due_reminders 一致（共用 REMIND_AT_SQL / REMINDABLE_SQL），
        // 否则调度器会被一个查不到任务的时刻唤醒、原地空转。
        let sql = format!(
            "
            SELECT MIN({REMIND_AT_SQL}) AS next_at
            FROM tasks
            WHERE status = 0
              AND is_deleted = 0
              AND reminded_at IS NULL
              AND {REMINDABLE_SQL}
        "
        );
        // MIN 在无匹配行时返回一行 NULL，所以走 `Option<String>` 接收避免 InvalidColumnType
        let next: Option<String> = conn.query_row(&sql, params![all_day_base_time], |row| {
            row.get::<_, Option<String>>(0)
        })?;
        Ok(next)
    }

    /// 标记任务已触发提醒（写入当前时刻到 reminded_at）
    pub fn mark_task_reminded(&self, id: i64) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        conn.execute(
            "UPDATE tasks SET reminded_at = datetime('now','localtime'), snooze_until = NULL
              WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    /// 稍后再提醒：从现在起 N 分钟后再提醒一次。
    ///
    /// 只写 snooze_until + 清 reminded_at，**不动 due_date**（v67 之前是把截止时间往后推，
    /// 推几次截止就晚几次，纯日期任务还被补成 23:59:59）。也不碰 updated_at：
    /// 推迟不是内容修改，不该让同步把它当成「刚改过」。
    pub fn snooze_task(&self, id: i64, minutes: i32) -> Result<bool, AppError> {
        if minutes <= 0 {
            return Err(AppError::InvalidInput("snooze 分钟数必须大于 0".into()));
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let affected = conn.execute(
            "UPDATE tasks
               SET snooze_until = datetime('now','localtime', '+' || ?1 || ' minutes'),
                   reminded_at = NULL
             WHERE id = ?2",
            params![minutes, id],
        )?;
        Ok(affected > 0)
    }

    // ─── 统计 ─────────────────────────────────

    pub fn get_task_stats(&self) -> Result<TaskStats, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        // v43 起删除任务改为软删墓碑（is_deleted=1，行不物理删除），列表查询都带
        // `is_deleted = 0` 过滤。统计查询必须同样排除墓碑行，否则已删任务仍被计入，
        // 导致侧边栏待办红色 Badge / 首页待办速览的数字减不掉（删完重启仍显示旧值）。
        let total_todo: usize = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status = 0 AND is_deleted = 0",
            [],
            |row| row.get(0),
        )?;
        let total_done: usize = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status = 1 AND is_deleted = 0",
            [],
            |row| row.get(0),
        )?;
        let urgent_todo: usize = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status = 0 AND priority = 0 AND is_deleted = 0",
            [],
            |row| row.get(0),
        )?;
        // 纯日期('YYYY-MM-DD') 视作当天 23:59:59；带时分的按实际时刻比较
        let overdue: usize = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status = 0 AND is_deleted = 0 AND due_date IS NOT NULL
                AND datetime(CASE WHEN LENGTH(due_date) <= 10
                                  THEN due_date || ' 23:59:59'
                                  ELSE due_date END)
                    < datetime('now','localtime')",
            [],
            |row| row.get(0),
        )?;
        let due_today: usize = conn.query_row(
            "SELECT COUNT(*) FROM tasks WHERE status = 0 AND is_deleted = 0 AND due_date IS NOT NULL
                AND DATE(due_date) = DATE('now','localtime')",
            [],
            |row| row.get(0),
        )?;
        Ok(TaskStats {
            total_todo,
            total_done,
            urgent_todo,
            overdue,
            due_today,
        })
    }

    // ─── 批次操作（AI 智能规划）─────────────────

    /// 删除某个 source_batch_id 下的所有任务（task_links 因 ON DELETE CASCADE 一并清掉）
    /// 返回删除的任务条数。
    pub fn delete_tasks_by_batch(&self, batch_id: &str) -> Result<usize, AppError> {
        if batch_id.trim().is_empty() {
            return Err(AppError::InvalidInput("batch_id 不能为空".into()));
        }
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let affected = conn.execute(
            "DELETE FROM tasks WHERE source_batch_id = ?1",
            params![batch_id],
        )?;
        Ok(affected)
    }

    // ─── 同步 V1 辅助 DAO（v43 引入，Phase D 时使用） ─────────────

    /// 按 stable_uuid 找本地任务 id（sync pull 端用）。含墓碑行（is_deleted=1）。
    #[allow(dead_code)]
    pub fn get_task_id_by_stable_uuid(
        &self,
        stable_uuid: &str,
    ) -> Result<Option<i64>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let id: Option<i64> = conn
            .query_row(
                "SELECT id FROM tasks WHERE stable_uuid = ?1",
                params![stable_uuid],
                |row| row.get(0),
            )
            .ok();
        Ok(id)
    }

    /// 同步层用：列出全部主任务（含墓碑），不带 subtask 计数 / link 关联。
    /// 子任务通过 list_subtasks_for_sync 单独取。
    #[allow(dead_code)]
    pub fn list_tasks_for_sync(&self) -> Result<Vec<Task>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT id, title, description, priority, important, status, due_date,
                    completed_at, created_at, updated_at, remind_before_minutes, reminded_at,
                    repeat_kind, repeat_interval, repeat_weekdays, repeat_until,
                    repeat_count, repeat_done_count, source_batch_id, category_id,
                    parent_task_id, kanban_stage, project_id, start_date,
                    stable_uuid, is_deleted
             FROM tasks
             ORDER BY id ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                // TEXT 列走降级读：本方法在同步 manifest 链路上，
                // 一个坏 cell 不该让整次同步失败。见 database::text_health。
                use crate::database::text_health::{get_opt_text_lossy, get_text_lossy};
                Ok(Task {
                    id: row.get(0)?,
                    title: get_text_lossy(row, 1, "tasks.title")?,
                    description: get_opt_text_lossy(row, 2, "tasks.description")?,
                    priority: row.get(3)?,
                    important: row.get::<_, i32>(4)? != 0,
                    status: row.get(5)?,
                    due_date: get_opt_text_lossy(row, 6, "tasks.due_date")?,
                    completed_at: get_opt_text_lossy(row, 7, "tasks.completed_at")?,
                    created_at: get_text_lossy(row, 8, "tasks.created_at")?,
                    updated_at: get_text_lossy(row, 9, "tasks.updated_at")?,
                    remind_before_minutes: row.get(10)?,
                    reminded_at: get_opt_text_lossy(row, 11, "tasks.reminded_at")?,
                    repeat_kind: get_text_lossy(row, 12, "tasks.repeat_kind")?,
                    repeat_interval: row.get(13)?,
                    repeat_weekdays: get_opt_text_lossy(row, 14, "tasks.repeat_weekdays")?,
                    repeat_until: get_opt_text_lossy(row, 15, "tasks.repeat_until")?,
                    repeat_count: row.get(16)?,
                    repeat_done_count: row.get(17)?,
                    source_batch_id: get_opt_text_lossy(row, 18, "tasks.source_batch_id")?,
                    category_id: row.get(19)?,
                    parent_task_id: row.get(20)?,
                    kanban_stage: get_text_lossy(row, 21, "tasks.kanban_stage")?,
                    project_id: row.get(22)?,
                    start_date: get_opt_text_lossy(row, 23, "tasks.start_date")?,
                    stable_uuid: get_opt_text_lossy(row, 24, "tasks.stable_uuid")?,
                    is_deleted: row.get::<_, i32>(25)? != 0,
                    subtask_done: 0,
                    subtask_total: 0,
                    attachment_count: 0,
                    snooze_until: None,
                    links: Vec::new(),
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// 同步 pull 端用：按已知 UUID 创建任务。
    /// 与 create_task 区别：UUID 来自远端，updated_at 也用远端值（不冒泡到 now，
    /// 避免 push/pull 反复震荡）。
    #[allow(dead_code)]
    pub fn create_task_with_uuid(
        &self,
        input: &CreateTaskInput,
        stable_uuid: &str,
        updated_at: &str,
        status: i32,
        completed_at: Option<&str>,
        kanban_stage: &str,
    ) -> Result<i64, AppError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let tx = conn.transaction()?;
        let kind = input
            .repeat_kind
            .as_deref()
            .filter(|k| !k.is_empty())
            .unwrap_or("none")
            .to_string();
        let interval = input.repeat_interval.unwrap_or(1).max(1);
        tx.execute(
            "INSERT INTO tasks (title, description, priority, important, due_date,
                                remind_before_minutes, repeat_kind, repeat_interval,
                                repeat_weekdays, repeat_until, repeat_count,
                                source_batch_id, category_id, parent_task_id,
                                project_id, start_date, stable_uuid,
                                status, completed_at, kanban_stage,
                                created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17,
                     ?18, ?19, ?20, ?21, ?21)",
            params![
                input.title,
                input.description,
                input.priority.unwrap_or(1),
                if input.important.unwrap_or(false) { 1 } else { 0 },
                input.due_date,
                input.remind_before_minutes,
                kind,
                interval,
                input.repeat_weekdays,
                input.repeat_until,
                input.repeat_count,
                input.source_batch_id,
                input.category_id,
                input.parent_task_id,
                input.project_id,
                input.start_date,
                stable_uuid,
                status,
                completed_at,
                kanban_stage,
                updated_at,
            ],
        )?;
        let task_id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(task_id)
    }

    /// 同步 pull 端 Pass 2：仅回填 parent_task_id（用远端 updated_at 避免 bump）。
    #[allow(dead_code)]
    pub fn set_task_parent_synced(
        &self,
        local_id: i64,
        parent_task_id: Option<i64>,
        updated_at: &str,
    ) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        conn.execute(
            "UPDATE tasks SET parent_task_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![parent_task_id, updated_at, local_id],
        )?;
        Ok(())
    }

    /// 同步 pull 端用：按 local_id 把任务全字段对齐远端 entry，updated_at 用远端值
    /// （避免双端 push/pull 互相 bump 引起震荡）。
    ///
    /// 不跨端字段保持本地原样：reminded_at / repeat_done_count /
    /// remind_before_minutes / source_batch_id（不在 SET 列表里）。
    #[allow(dead_code)]
    pub fn update_task_synced(
        &self,
        local_id: i64,
        title: &str,
        description: Option<&str>,
        priority: i32,
        important: bool,
        status: i32,
        due_date: Option<&str>,
        start_date: Option<&str>,
        completed_at: Option<&str>,
        kanban_stage: &str,
        category_id: Option<i64>,
        project_id: Option<i64>,
        parent_task_id: Option<i64>,
        repeat_kind: &str,
        repeat_interval: i32,
        repeat_weekdays: Option<&str>,
        repeat_until: Option<&str>,
        repeat_count: Option<i32>,
        is_deleted: bool,
        updated_at: &str,
    ) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        conn.execute(
            "UPDATE tasks
             SET title = ?1, description = ?2, priority = ?3, important = ?4, status = ?5,
                 due_date = ?6, start_date = ?7, completed_at = ?8, kanban_stage = ?9,
                 category_id = ?10, project_id = ?11, parent_task_id = ?12,
                 repeat_kind = ?13, repeat_interval = ?14, repeat_weekdays = ?15,
                 repeat_until = ?16, repeat_count = ?17, is_deleted = ?18,
                 updated_at = ?19
             WHERE id = ?20",
            params![
                title,
                description,
                priority,
                if important { 1 } else { 0 },
                status,
                due_date,
                start_date,
                completed_at,
                kanban_stage,
                category_id,
                project_id,
                parent_task_id,
                repeat_kind,
                repeat_interval,
                repeat_weekdays,
                repeat_until,
                repeat_count,
                if is_deleted { 1 } else { 0 },
                updated_at,
                local_id,
            ],
        )?;
        Ok(())
    }

    /// 同步 pull 写入提前量，并按新的提醒时刻重置本地「已提醒」标记。
    ///
    /// - 提醒时刻还没到 → 清掉 reminded_at（截止 / 提前量在别处改过，要按新时刻再提醒一次）
    /// - 已经过了 → 记为已提醒：别的设备当时已经提醒过；更重要的是，升级后第一次同步会把
    ///   一大批早已过期的老任务带上提前量，不压住就会一口气全弹出来
    ///
    /// 不碰 updated_at（被动接收）。`all_day_base_time` 是全天任务的提醒钟点（HH:MM:SS）。
    pub fn apply_synced_task_reminder(
        &self,
        local_id: i64,
        remind_before_minutes: Option<i32>,
        all_day_base_time: &str,
    ) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        conn.execute(
            "UPDATE tasks SET remind_before_minutes = ?1 WHERE id = ?2",
            params![remind_before_minutes, local_id],
        )?;
        let sql = format!(
            "UPDATE tasks
             SET reminded_at = CASE
                 WHEN {REMIND_AT_SQL} <= datetime('now','localtime')
                 THEN COALESCE(reminded_at, datetime('now','localtime'))
                 ELSE NULL END
             WHERE id = ?2 AND status = 0 AND is_deleted = 0 AND {REMINDABLE_SQL}"
        );
        conn.execute(&sql, params![all_day_base_time, local_id])?;
        Ok(())
    }
}

fn insert_link(conn: &Connection, task_id: i64, input: &TaskLinkInput) -> Result<(), AppError> {
    if !["note", "path", "url"].contains(&input.kind.as_str()) {
        return Err(AppError::InvalidInput(format!(
            "非法的关联类型: {}",
            input.kind
        )));
    }
    if input.target.trim().is_empty() {
        return Err(AppError::InvalidInput("关联目标不能为空".into()));
    }
    conn.execute(
        "INSERT INTO task_links (task_id, kind, target, label) VALUES (?1, ?2, ?3, ?4)",
        params![task_id, input.kind, input.target, input.label],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::database::Database;
    use crate::models::CreateTaskInput;

    fn fresh() -> Database {
        Database::init(":memory:").unwrap()
    }

    /// 最小任务入参；priority=0 表示「紧急」（即喂给侧边栏红色 Badge 的 urgent_todo）。
    fn urgent_task(title: &str) -> CreateTaskInput {
        CreateTaskInput {
            title: title.into(),
            description: None,
            priority: Some(0), // 0 = 紧急
            important: None,
            due_date: None,
            remind_before_minutes: None,
            links: None,
            repeat_kind: None,
            repeat_interval: None,
            repeat_weekdays: None,
            repeat_until: None,
            repeat_count: None,
            source_batch_id: None,
            category_id: None,
            parent_task_id: None,
            project_id: None,
            start_date: None,
        }
    }

    /// 回归：v43 软删墓碑（is_deleted=1）必须从 get_task_stats 中剔除。
    /// 否则用户删除任务后，侧边栏待办红色 Badge 的数字减不掉，重启仍显示旧值。
    #[test]
    fn deleted_tasks_excluded_from_stats() {
        let db = fresh();
        let id1 = db.create_task(urgent_task("测试任务1")).unwrap();
        db.create_task(urgent_task("测试任务2")).unwrap();

        // 初始：两条未完成 + 紧急
        let s = db.get_task_stats().unwrap();
        assert_eq!(s.total_todo, 2);
        assert_eq!(s.urgent_todo, 2);

        // 软删一条 → 统计应立即减 1（墓碑行不计入）
        assert!(db.delete_task(id1).unwrap());
        let s = db.get_task_stats().unwrap();
        assert_eq!(s.total_todo, 1, "软删任务不应再计入 total_todo");
        assert_eq!(
            s.urgent_todo, 1,
            "软删任务不应再计入 urgent_todo（侧边栏待办 Badge 的数据源）"
        );
    }

    /// 撤销删除：墓碑行恢复后重新计入统计；未删除的行不受影响、不计入返回数
    #[test]
    fn restore_deleted_tasks_undoes_tombstone() {
        let db = fresh();
        let id1 = db.create_task(urgent_task("要撤销的")).unwrap();
        let id2 = db.create_task(urgent_task("没删的")).unwrap();
        assert_eq!(db.delete_tasks_by_ids(&[id1]).unwrap(), 1);
        assert_eq!(db.get_task_stats().unwrap().total_todo, 1);

        assert_eq!(db.restore_tasks_by_ids(&[id1, id2]).unwrap(), 1, "只恢复墓碑行");
        assert_eq!(db.get_task_stats().unwrap().total_todo, 2);
        assert!(db.get_task(id1).unwrap().is_some_and(|t| !t.is_deleted));
        assert_eq!(db.restore_tasks_by_ids(&[]).unwrap(), 0);
    }

    /// 构造一条任务入参：可指定截止时间 / 提前提醒分钟 / 父任务。
    fn task_input(
        title: &str,
        due: Option<&str>,
        remind: Option<i32>,
        parent: Option<i64>,
    ) -> CreateTaskInput {
        CreateTaskInput {
            title: title.into(),
            description: None,
            priority: Some(1),
            important: None,
            due_date: due.map(|s| s.to_string()),
            remind_before_minutes: remind,
            links: None,
            repeat_kind: None,
            repeat_interval: None,
            repeat_weekdays: None,
            repeat_until: None,
            repeat_count: None,
            source_batch_id: None,
            category_id: None,
            parent_task_id: parent,
            project_id: None,
            start_date: None,
        }
    }

    /// 日记页「当天待办」：截止在这天的 + 这天完成的；include_overdue 再带上逾期未完成的；
    /// 已放弃的不列
    #[test]
    fn list_tasks_by_day() {
        let db = fresh();
        let due_today = db.create_task(task_input("今天截止", Some("2026-11-18"), None, None)).unwrap();
        let due_today_timed = db
            .create_task(task_input("今天下午", Some("2026-11-18 15:00:00"), None, None))
            .unwrap();
        let overdue = db.create_task(task_input("逾期", Some("2026-11-10"), None, None)).unwrap();
        let tomorrow = db.create_task(task_input("明天", Some("2026-11-19"), None, None)).unwrap();
        // 时间段：上周开始、下周结束 → 今天要列；还没开始的不列
        let span = db.create_task(task_input("时间段", Some("2026-11-25"), None, None)).unwrap();
        let not_started = db.create_task(task_input("下周才开始", Some("2026-11-30"), None, None)).unwrap();
        {
            let conn = db.conn_lock().unwrap();
            conn.execute("UPDATE tasks SET start_date = '2026-11-10' WHERE id = ?1", [span]).unwrap();
            conn.execute("UPDATE tasks SET start_date = '2026-11-23' WHERE id = ?1", [not_started]).unwrap();
        }
        let done_today = db.create_task(task_input("今天做完的", None, None, None)).unwrap();
        let abandoned = db.create_task(task_input("放弃", Some("2026-11-18"), None, None)).unwrap();
        db.abandon_task(abandoned).unwrap();
        {
            let conn = db.conn_lock().unwrap();
            conn.execute(
                "UPDATE tasks SET status = 1, completed_at = '2026-11-18 10:00:00' WHERE id = ?1",
                [done_today],
            )
            .unwrap();
        }

        let ids = |include_overdue: bool| -> Vec<i64> {
            let mut v: Vec<i64> = db
                .list_tasks(crate::models::TaskQuery {
                    day: Some("2026-11-18".into()),
                    include_overdue: Some(include_overdue),
                    ..Default::default()
                })
                .unwrap()
                .into_iter()
                .map(|t| t.id)
                .collect();
            v.sort();
            v
        };
        let mut expect = vec![due_today, due_today_timed, done_today, span];
        expect.sort();
        assert_eq!(ids(false), expect);
        expect.push(overdue);
        expect.sort();
        assert_eq!(ids(true), expect);
        assert!(!ids(true).contains(&tomorrow));
        assert!(!ids(true).contains(&not_started));
    }

    /// 回归：调度器的"下次唤醒时刻"（peek_next_due_at）与醒来后的实际扫描
    /// （list_due_reminders）必须对「子任务算不算待提醒」给出一致答案。
    ///
    /// 两者曾经不一致：list 带 `AND parent_task_id IS NULL`、peek 没带。后果是调度器
    /// 被一条子任务的时刻唤醒，醒来却一条都查不到，于是按同一个（已过期的）时刻
    /// 重新入睡 —— 空转，甚至忙循环烧 CPU。子任务支持单独设时间后这条路径会被真正走到，
    /// 这个测试把两处口径钉死。
    #[test]
    fn peek_and_list_agree_on_subtask_reminders() {
        let db = fresh();
        let parent = db
            .create_task(task_input("主任务", Some("2030-01-01 09:00:00"), Some(0), None))
            .unwrap();
        // 只有子任务已经到点；主任务在很远的未来，不会干扰断言
        db.create_task(task_input(
            "子任务",
            Some("2020-01-01 09:00:00"),
            Some(0),
            Some(parent),
        ))
        .unwrap();

        let base = "09:00:00";
        let due = db.list_due_reminders(base).unwrap();
        let next = db.peek_next_due_at(base).unwrap();

        assert!(next.is_some(), "peek 应给出待提醒时刻");
        assert!(
            !due.is_empty(),
            "peek 说有待提醒任务，list 就必须查得到，否则调度器空转"
        );
        assert!(
            due.iter().any(|t| t.title == "子任务"),
            "设了提醒的子任务应当参与提醒"
        );
    }

    /// 放弃任务（status=2）后：不进待办统计、不参与提醒扫描。
    ///
    /// 这两条是"放弃"区别于"未完成"的全部意义所在——放弃的事不该继续催你，
    /// 也不该让侧边栏红色 Badge 一直挂着数字。全库 status 判断都是精确等值
    /// （`status = 0` / `status = 1`），所以放弃态天然两边都不落；本测试把这个
    /// 隐式保证钉死，防止以后有人把某处查询改成 `status != 1` 之类的二元写法。
    #[test]
    fn abandoned_task_excluded_from_stats_and_reminders() {
        let db = fresh();
        let keep = db
            .create_task(task_input("保留的", Some("2020-01-01 09:00:00"), Some(0), None))
            .unwrap();
        let drop_it = db
            .create_task(task_input("要放弃的", Some("2020-01-01 09:00:00"), Some(0), None))
            .unwrap();

        // 放弃前：两条都算未完成、两条都待提醒
        let s = db.get_task_stats().unwrap();
        assert_eq!(s.total_todo, 2);
        assert_eq!(db.list_due_reminders("09:00:00").unwrap().len(), 2);

        db.abandon_task(drop_it).unwrap();

        let s = db.get_task_stats().unwrap();
        assert_eq!(s.total_todo, 1, "放弃的任务不该再计入未完成");
        assert_eq!(s.total_done, 0, "放弃 ≠ 完成，不该计入完成数");
        let due = db.list_due_reminders("09:00:00").unwrap();
        assert_eq!(due.len(), 1, "放弃的任务不该再被提醒");
        assert_eq!(due[0].id, keep);
    }

    /// 勾选框不能把放弃态切回未完成 —— 否则用户随手一勾就把放弃的任务
    /// 捞回待办列表，且不知道自己干了什么。放弃 → 未完成只能走显式「恢复」。
    #[test]
    fn toggle_does_not_revive_abandoned_task() {
        let db = fresh();
        let id = db.create_task(task_input("放弃的", None, None, None)).unwrap();
        db.abandon_task(id).unwrap();

        let after_toggle = db.toggle_task_status(id).unwrap();
        assert_eq!(after_toggle, 2, "toggle 应原样返回放弃态");
        assert_eq!(db.get_task_stats().unwrap().total_todo, 0, "不该被捞回待办");

        // 显式恢复才回到未完成
        db.restore_abandoned_task(id).unwrap();
        assert_eq!(db.get_task_stats().unwrap().total_todo, 1);
    }

    /// 恢复只对放弃态生效：别把已完成的任务"恢复"成未完成
    #[test]
    fn restore_only_affects_abandoned() {
        let db = fresh();
        let id = db.create_task(task_input("已完成的", None, None, None)).unwrap();
        db.toggle_task_status(id).unwrap(); // → 已完成
        assert_eq!(db.get_task_stats().unwrap().total_done, 1);

        db.restore_abandoned_task(id).unwrap(); // 对已完成任务无操作
        assert_eq!(
            db.get_task_stats().unwrap().total_done,
            1,
            "已完成的任务不该被 restore 改成未完成"
        );
    }

    /// 没设 remind_before_minutes 的子任务不参与提醒 —— 保证老数据（以及只设了
    /// 日期没设提醒的子任务）不会突然开始弹通知。
    #[test]
    fn subtask_without_reminder_is_ignored() {
        let db = fresh();
        let parent = db.create_task(task_input("主任务", None, None, None)).unwrap();
        db.create_task(task_input(
            "只有日期的子任务",
            Some("2020-01-01 09:00:00"),
            None,
            Some(parent),
        ))
        .unwrap();

        let due = db.list_due_reminders("09:00:00").unwrap();
        assert!(due.is_empty(), "没设提醒的任务不该被扫成待提醒");
    }

    fn set_raw(db: &Database, sql: &str) {
        db.conn.lock().unwrap().execute_batch(sql).unwrap();
    }

    fn snooze_of(db: &Database, id: i64) -> Option<String> {
        db.conn
            .lock()
            .unwrap()
            .query_row("SELECT snooze_until FROM tasks WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .unwrap()
    }

    /// v67：稍后提醒不改截止时间（以前推两次截止就晚一小时、纯日期被补成 23:59:59）
    #[test]
    fn snooze_keeps_due_date_and_delays_reminder() {
        let db = fresh();
        let id = db
            .create_task(task_input("交报告", Some("2020-01-01"), Some(0), None))
            .unwrap();
        assert_eq!(db.list_due_reminders("09:00:00").unwrap().len(), 1);
        db.mark_task_reminded(id).unwrap();

        assert!(db.snooze_task(id, 30).unwrap());
        let t = db.get_task(id).unwrap().unwrap();
        assert_eq!(t.due_date.as_deref(), Some("2020-01-01"), "截止时间不该被推迟改写");
        assert!(t.reminded_at.is_none());
        assert!(t.snooze_until.is_some());

        // 推迟期内：不提醒，但调度器要知道 30 分钟后醒
        assert!(db.list_due_reminders("09:00:00").unwrap().is_empty());
        assert_eq!(db.peek_next_due_at("09:00:00").unwrap(), t.snooze_until);

        // 推迟到点：再提醒一次，触发后清掉 snooze_until
        set_raw(&db, &format!("UPDATE tasks SET snooze_until = '2020-01-01 00:00:00' WHERE id = {id}"));
        assert_eq!(db.list_due_reminders("09:00:00").unwrap().len(), 1);
        db.mark_task_reminded(id).unwrap();
        assert_eq!(snooze_of(&db, id), None);
        assert!(db.list_due_reminders("09:00:00").unwrap().is_empty());
    }

    /// 完成 / 改截止 / 改提醒时机：旧的稍后提醒作废
    #[test]
    fn snooze_cleared_by_complete_and_edits() {
        let db = fresh();
        let id = db
            .create_task(task_input("开会", Some("2099-01-01 10:00:00"), Some(10), None))
            .unwrap();

        db.snooze_task(id, 30).unwrap();
        db.toggle_task_status(id).unwrap(); // 完成
        assert_eq!(snooze_of(&db, id), None);
        db.toggle_task_status(id).unwrap(); // 取消完成：不能把旧推迟复活
        assert!(db.list_due_reminders("09:00:00").unwrap().is_empty());

        db.snooze_task(id, 30).unwrap();
        let input: crate::models::UpdateTaskInput =
            serde_json::from_value(serde_json::json!({ "due_date": "2099-02-01 10:00:00" }))
                .unwrap();
        db.update_task(id, input).unwrap();
        assert_eq!(snooze_of(&db, id), None);

        db.snooze_task(id, 30).unwrap();
        let input: crate::models::UpdateTaskInput =
            serde_json::from_value(serde_json::json!({ "remind_before_minutes": 60 })).unwrap();
        db.update_task(id, input).unwrap();
        assert_eq!(snooze_of(&db, id), None);

        // 改标题这类无关修改不动推迟
        db.snooze_task(id, 30).unwrap();
        let input: crate::models::UpdateTaskInput =
            serde_json::from_value(serde_json::json!({ "title": "开会（改名）" })).unwrap();
        db.update_task(id, input).unwrap();
        assert!(snooze_of(&db, id).is_some());
    }

    /// 推迟中的循环任务不参与「未处理自动滚动」—— 用户已经说了等会儿再说
    #[test]
    fn snoozed_recurring_task_not_listed_for_rollover() {
        let db = fresh();
        let mut input = task_input("每日站会", Some("2020-01-01 09:00:00"), Some(10), None);
        input.repeat_kind = Some("daily".into());
        let id = db.create_task(input).unwrap();
        assert_eq!(db.list_recurring_reminder_tasks().unwrap().len(), 1);

        db.snooze_task(id, 30).unwrap();
        assert!(db.list_recurring_reminder_tasks().unwrap().is_empty());
    }
}
