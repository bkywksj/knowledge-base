pub mod ai;
pub mod cards;
// 中文查询的加权 n-gram 展开（FTS5 unicode61 把连续汉字并成一个长 token，
// 前缀匹配与 LIKE 都覆盖不到"词在中间"的情况）
pub mod cjk;
// Excel 二维数据集（schema v60）：区域元信息 / 列画像 / 行数据 JSON
pub mod dataset;
// 数据集查询计划执行器（P2-3）：模型填结构化计划，我们拼参数化 SQL —— 它永远不写 SQL
pub mod dataset_query;
#[cfg(test)]
mod dataset_query_tests;
pub mod dataview;
pub mod folders;
// 多路召回融合（RRF）：LIKE 与 FTS5 的分数量纲不同，只能按名次融合
pub mod fusion;
pub mod links;
pub mod mcp_servers;
pub mod note_attachments;
// 「笔记任务」：找正文含 Markdown 任务框的笔记
pub mod note_tasks;
pub mod notes;
pub mod prompt;
pub mod push;
pub mod schema;
pub mod search;
pub mod snapshots;
pub mod sync;
pub mod sync_v1;
pub mod sync_content;
pub mod sync_ai;
pub mod tags;
pub mod projects;
pub mod task_attachments;
pub mod task_categories;
pub mod tasks;
pub mod templates;
pub mod text_health;
pub mod url_mapping;
pub mod whiteboard;

use std::sync::Mutex;

use rusqlite::Connection;

use crate::error::AppError;
use crate::models::AppConfig;

/// 数据库封装，线程安全
pub struct Database {
    conn: Mutex<Connection>,
    /// 当前连接对应的磁盘文件路径。`release()` 期间（连接切到 :memory:）以及
    /// 内存库时为 None。给需要「另开一条连接、不占主锁」的长操作用（如 VACUUM INTO）。
    path: Mutex<Option<String>>,
}

/// `:memory:` / 空路径不是可再次打开的文件，另开连接只会得到一个全新的空库
/// 升级前备份的文件名中缀：`app.db.before-upgrade-<时间戳>-v<旧版本>`
const BEFORE_UPGRADE_INFIX: &str = ".before-upgrade-";
/// 升级前备份保留份数（每份都是整库，多了占盘）
const BEFORE_UPGRADE_KEEP: usize = 2;

/// 用 `VACUUM INTO` 把库导出成一个完整的单文件。
///
/// 不能直接复制 `app.db`：内容可能还在 `-wal` 里没合并（线上真实见过 4KB 主文件 + 2.8MB WAL），
/// 只复制主文件得到的是空壳。先写临时文件，成功才改名，中途失败不留半截备份。
pub(crate) fn vacuum_into_file(conn: &Connection, target: &std::path::Path) -> Result<(), AppError> {
    let mut tmp = target.as_os_str().to_os_string();
    tmp.push(".tmp");
    let tmp = std::path::PathBuf::from(tmp);
    let _ = std::fs::remove_file(&tmp);
    let result = conn
        .execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])
        .map_err(AppError::from)
        .and_then(|_| std::fs::rename(&tmp, target).map_err(AppError::from));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// 库版本低于当前应用（马上要跑迁移）时，先导出一份。
///
/// 备份失败就不升级：宁可这次打不开并说清原因，也不在没有退路时改写用户的库。
fn backup_before_upgrade(conn: &Connection, db_path: &str) -> Result<(), AppError> {
    let Some(path) = file_backed(db_path) else {
        return Ok(());
    };
    let version = schema::get_version(conn)?;
    // 0 = 新库没东西可备份；不低于当前版本 = 不会跑迁移（过高的由 migrate 报错）
    if version <= 0 || version >= schema::SCHEMA_VERSION {
        return Ok(());
    }
    let db = std::path::Path::new(&path);
    let (Some(dir), Some(name)) = (db.parent(), db.file_name().and_then(|s| s.to_str())) else {
        return Ok(());
    };
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    let target = dir.join(format!("{name}{BEFORE_UPGRADE_INFIX}{stamp}-v{version}"));
    vacuum_into_file(conn, &target)?;
    log::info!("[db] 升级前已备份: {}", target.display());

    // 时间戳在前，文件名字典序 == 时间序
    let prefix = format!("{name}{BEFORE_UPGRADE_INFIX}");
    let mut backups: Vec<std::path::PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.starts_with(&prefix) && !n.ends_with(".tmp"))
        })
        .collect();
    backups.sort();
    if backups.len() > BEFORE_UPGRADE_KEEP {
        let drop_count = backups.len() - BEFORE_UPGRADE_KEEP;
        for old in backups.into_iter().take(drop_count) {
            if let Err(e) = std::fs::remove_file(&old) {
                log::warn!("[db] 清理旧的升级前备份 {} 失败: {}", old.display(), e);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod notes_written_on_tests {
    use super::*;
    use crate::models::NoteInput;

    #[test]
    fn matches_writing_trend_and_hides_hidden_notes() {
        let db = Database::init(":memory:").unwrap();
        let mk = |t: &str| {
            db.create_note(&NoteInput { title: t.into(), content: "一二三".into(), folder_id: None })
                .unwrap()
                .id
        };
        let (a, b, hidden, old) = (mk("甲"), mk("乙"), mk("隐藏的"), mk("昨天的"));
        {
            let c = db.conn_lock().unwrap();
            c.execute("UPDATE notes SET is_hidden = 1 WHERE id = ?1", [hidden]).unwrap();
            c.execute(
                "UPDATE notes SET updated_at = datetime('now', 'localtime', '-1 day') WHERE id = ?1",
                [old],
            )
            .unwrap();
        }
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        let day = db.list_notes_written_on(&today).unwrap();
        let ids: Vec<i64> = day.notes.iter().map(|n| n.id).collect();
        assert!(ids.contains(&a) && ids.contains(&b), "{ids:?}");
        assert!(!ids.contains(&hidden) && !ids.contains(&old), "{ids:?}");
        assert_eq!(day.hidden_count, 1);

        // 字数加起来等于热力图当天的格子（隐藏笔记也算在格子里）
        let trend = db.get_writing_trend(2).unwrap();
        let cell = trend.iter().find(|d| d.date == today).unwrap();
        assert_eq!(cell.note_count, day.notes.len() + day.hidden_count);
    }

    /// 首页「笔记总数」与笔记列表同口径：日记 / 隐藏 / 临时笔记不计入
    #[test]
    fn dashboard_total_notes_matches_note_list() {
        let db = Database::init(":memory:").unwrap();
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        // 新用户只点过「今日日记」：首页不应显示 1
        db.get_or_create_daily(&today).unwrap();
        assert_eq!(db.get_dashboard_stats().unwrap().total_notes, 0);

        let mk = |t: &str| {
            db.create_note(&NoteInput { title: t.into(), content: "x".into(), folder_id: None })
                .unwrap()
                .id
        };
        let (_normal, hidden, scratch) = (mk("普通"), mk("隐藏"), mk("临时"));
        {
            let c = db.conn_lock().unwrap();
            c.execute("UPDATE notes SET is_hidden = 1 WHERE id = ?1", [hidden]).unwrap();
            c.execute("UPDATE notes SET is_scratch = 1 WHERE id = ?1", [scratch]).unwrap();
        }
        let stats = db.get_dashboard_stats().unwrap();
        assert_eq!(stats.total_notes, 1);
        assert_eq!(stats.today_updated, 1);
    }
}

fn file_backed(db_path: &str) -> Option<String> {
    if db_path.is_empty() || db_path == ":memory:" || db_path.starts_with("file::memory:") {
        None
    } else {
        Some(db_path.to_string())
    }
}

impl Database {
    /// 初始化数据库（创建或打开 + 自动迁移）
    pub fn init(db_path: &str) -> Result<Self, AppError> {
        let conn = Connection::open(db_path)?;

        // 启用 WAL 模式提升并发性能
        conn.pragma_update(None, "journal_mode", "WAL")?;

        // 启用外键约束（SQLite 默认关闭，不开则 ON DELETE CASCADE 不生效）
        conn.pragma_update(None, "foreign_keys", "ON")?;

        // WAL 下 NORMAL 足够安全（只有断电可能丢最后一次事务），比 FULL 快 2~5 倍
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // 负数表示 KB，-64000 = 64MB 内存页缓存，减少磁盘读取（默认 2MB 远远不够）
        conn.pragma_update(None, "cache_size", -64000)?;
        // 32MB 内存映射，加速大范围顺序读（例如笔记列表、图谱）
        conn.pragma_update(None, "mmap_size", 33_554_432_i64)?;
        // 排序/临时表走内存，避免磁盘 I/O
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        // 删掉 / 改掉的内容在文件里清零，否则笔记加密后旧明文还留在空闲页里
        conn.pragma_update(None, "secure_delete", "ON")?;
        // 并发锁等待 5 秒再报 SQLITE_BUSY，避免瞬时冲突立即失败
        conn.busy_timeout(std::time::Duration::from_secs(5))?;

        // 升级前先留一份：迁移会改写用户的库，脚本有 bug 时这是唯一能原样回退的东西
        backup_before_upgrade(&conn, db_path)?;

        // 执行 Schema 迁移
        schema::migrate(&conn)?;
        snapshots::purge_encrypted_note_snapshots(&conn);

        Ok(Self {
            conn: Mutex::new(conn),
            path: Mutex::new(file_backed(db_path)),
        })
    }

    /// 当前数据库文件路径（release 期间 / 内存库返回 None）
    pub fn file_path(&self) -> Option<String> {
        self.path.lock().ok().and_then(|g| g.clone())
    }

    /// 获取数据库连接锁（供 Service 层复杂操作使用）
    pub fn conn_lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, AppError> {
        self.conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))
    }

    /// 读 SQLite 的 `PRAGMA data_version`。
    ///
    /// 该值在**其他连接**（含其他进程，如独立的 kb-mcp.exe，或 in-memory MCP 的独立连接）
    /// 写入本 db 后递增；而**本连接自身**的写入不会改变它。正好用来侦测「外部写入」——
    /// 用于后台 watcher 轮询，外部 agent 改了笔记/任务后通知前端刷新列表。
    pub fn data_version(&self) -> Result<i64, AppError> {
        let conn = self.conn_lock()?;
        let v: i64 = conn.pragma_query_value(None, "data_version", |row| row.get(0))?;
        Ok(v)
    }

    /// 临时释放对 db 文件的所有占用：把 Connection 切到 `:memory:`，
    /// 让旧 connection（含 mmap + 文件句柄）被 drop。
    ///
    /// **使用场景**：Windows 上 SQLite 默认 mmap 持有 app.db 文件，
    /// 想用 `fs::File::create` 覆盖该文件会撞 `ERROR_USER_MAPPED_FILE` (1224)。
    /// 同步从 zip / WebDAV 拉取时必须先调本方法释放，覆盖完再 reopen 回真实路径。
    ///
    /// **重要**：调用方必须保证之后会调 `reopen()` 恢复真实 db；
    /// 否则后续所有 db 查询都会落到 `:memory:` 这个空库上。
    pub fn release(&self) -> Result<(), AppError> {
        let mut guard = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        // 切到 :memory: → 旧 connection 被 drop → 旧文件 mmap + handle 释放
        *guard = Connection::open_in_memory()?;
        if let Ok(mut p) = self.path.lock() {
            *p = None;
        }
        log::info!("[db] 临时释放真实 db 连接（已切到 :memory:）");
        Ok(())
    }

    /// 热重载数据库连接：drop 旧 Connection → 重新打开新文件。
    ///
    /// **使用场景**：从云端 / 本地 zip 导入快照时，`app.db` 文件被外部覆盖，
    /// 当前进程持有的旧 Connection 仍指向旧 inode（含 page cache + WAL 状态），
    /// 后续查询会拿到旧数据。导入完后调本方法热替换连接，无需重启应用。
    ///
    /// 实现要点：
    /// - 整个过程持有 Mutex，序列化所有读写，保证导入瞬间不会有并发查询拿到不一致数据
    /// - 重建后必须重跑 PRAGMA（init 里那一套）；不跑会丢 WAL/foreign_keys 等设置
    /// - **必须跑 `schema::migrate`**：见下方说明
    ///
    /// ## 为什么一定要跑迁移
    ///
    /// 这里曾经刻意**不跑** migrate，理由是"导入的 db 已经是同版本/更高版本"。
    /// 这个前提是错的 —— 用户恢复**半年前的老备份**是最常见的场景。老库缺少后续版本新增的
    /// 列 / 表，reopen 之后当前会话的所有查询会直接撞 `no such column`，界面全线报错，
    /// 必须重启应用才能自愈（重启时 `init` 才会跑 migrate 补上）。
    ///
    /// 跑 migrate 是安全的：`schema::migrate` 是幂等的递增迁移，同版本库进去等于 no-op；
    /// 而**更高**版本的库根本走不到这里 —— 导入端在替换文件前就已经拦截了
    /// （见 `SyncService::verify_sqlite_snapshot`），所以 migrate 里那条
    /// "版本高于应用支持" 的分支在此路径下不会触发。
    pub fn reopen(&self, db_path: &str) -> Result<(), AppError> {
        let mut guard = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;

        // drop 旧连接（替换前手动 drop 让 OS 释放文件句柄；Mutex 替换语义本身也会 drop）
        let new_conn = Connection::open(db_path)?;

        // 重跑 PRAGMA（与 init 保持一致）
        new_conn.pragma_update(None, "journal_mode", "WAL")?;
        new_conn.pragma_update(None, "foreign_keys", "ON")?;
        new_conn.pragma_update(None, "synchronous", "NORMAL")?;
        new_conn.pragma_update(None, "cache_size", -64000)?;
        new_conn.pragma_update(None, "mmap_size", 33_554_432_i64)?;
        new_conn.pragma_update(None, "temp_store", "MEMORY")?;
        new_conn.pragma_update(None, "secure_delete", "ON")?;
        new_conn.busy_timeout(std::time::Duration::from_secs(5))?;

        // 把导入进来的老库升到当前 schema（幂等；同版本 = no-op）
        let before = schema::get_version(&new_conn)?;
        schema::migrate(&new_conn)?;
        let after = schema::get_version(&new_conn)?;
        if before != after {
            log::info!(
                "[db] 热重载时把导入的数据库从 schema v{} 迁移到 v{}",
                before,
                after
            );
        }

        snapshots::purge_encrypted_note_snapshots(&new_conn);

        *guard = new_conn;
        if let Ok(mut p) = self.path.lock() {
            *p = file_backed(db_path);
        }
        log::info!("[db] 已热重载数据库连接: {}", db_path);
        Ok(())
    }

    // ─── 配置 DAO ────────────────────────────────────

    /// 获取所有配置
    pub fn get_all_config(&self) -> Result<Vec<AppConfig>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare("SELECT key, value FROM app_config ORDER BY key")?;
        let configs = stmt
            .query_map([], |row| {
                Ok(AppConfig {
                    key: row.get(0)?,
                    value: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(configs)
    }

    /// 获取单个配置
    pub fn get_config(&self, key: &str) -> Result<Option<String>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare("SELECT value FROM app_config WHERE key = ?1")?;
        let result = stmt.query_row([key], |row| row.get::<_, String>(0)).ok();
        Ok(result)
    }

    /// 设置配置（upsert）
    pub fn set_config(&self, key: &str, value: &str) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        conn.execute(
            "INSERT INTO app_config (key, value, updated_at)
             VALUES (?1, ?2, datetime('now', 'localtime'))
             ON CONFLICT(key) DO UPDATE SET
               value = excluded.value,
               updated_at = excluded.updated_at",
            [key, value],
        )?;
        Ok(())
    }

    // ─── 统计 DAO ─────────────────────────────────────

    /// 获取首页统计数据
    ///
    /// 合并成 2 条 SQL：一次算 notes 相关（4 项），一次算 folders/tags/links 行数。
    /// 旧实现 6 次 query_row + `updated_at LIKE '2026-04-22%'` 会走全表扫描（字符串前缀匹配
    /// 不能命中 idx_notes_updated 索引），合并后锁持有时间显著降低。
    pub fn get_dashboard_stats(&self) -> Result<crate::models::DashboardStats, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;

        let today = chrono::Local::now().format("%Y-%m-%d").to_string();

        // 对 notes 的聚合用一次扫描完成
        // 注：total_words / last_written_at 排除「导入」笔记（source_file_path IS NOT NULL），
        // 导入的 PDF/手册等不算用户的「写作」，否则 25 万字的导入会灌爆写作活力。
        // 日记（is_daily=1）属于手写，正常计入。
        // total_notes / today_updated 与笔记列表（notes.rs list_notes）同口径：排除隐藏 / 临时 / 日记，
        // 否则只点过「今日日记」的新用户首页显示「笔记总数 1」而列表里一篇都没有（用户反馈）。
        let (total_notes, today_updated, total_words, last_written_at): (
            usize,
            usize,
            usize,
            Option<String>,
        ) = conn.query_row(
            "SELECT
                COUNT(*) FILTER (WHERE is_deleted = 0 AND is_hidden = 0 AND is_scratch = 0 AND is_daily = 0),
                COUNT(*) FILTER (WHERE is_deleted = 0 AND is_hidden = 0 AND is_scratch = 0 AND is_daily = 0
                                 AND substr(updated_at, 1, 10) = ?1),
                COALESCE(SUM(word_count) FILTER (WHERE is_deleted = 0 AND source_file_path IS NULL), 0),
                MAX(updated_at) FILTER (WHERE is_deleted = 0 AND source_file_path IS NULL)
             FROM notes",
            [&today],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get::<_, i64>(2)? as usize,
                    row.get(3)?,
                ))
            },
        )?;

        let total_folders: usize =
            conn.query_row("SELECT COUNT(*) FROM folders", [], |row| row.get(0))?;
        let total_tags: usize =
            conn.query_row("SELECT COUNT(*) FROM tags", [], |row| row.get(0))?;
        let total_links: usize =
            conn.query_row("SELECT COUNT(*) FROM note_links", [], |row| row.get(0))?;

        Ok(crate::models::DashboardStats {
            total_notes,
            total_folders,
            total_tags,
            total_links,
            today_updated,
            total_words,
            last_written_at,
        })
    }

    /// 获取最近 N 天的写作趋势
    pub fn get_writing_trend(
        &self,
        days: i32,
    ) -> Result<Vec<crate::models::DailyWritingStat>, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare(
            // 含日记（is_daily 不过滤）；排除「导入」笔记（source_file_path IS NOT NULL），
            // 与 get_dashboard_stats 的字数口径保持一致，避免导入大文件压平整张图。
            "SELECT DATE(updated_at) as d, COUNT(*) as cnt, COALESCE(SUM(word_count), 0) as wc
             FROM notes
             WHERE is_deleted = 0
               AND source_file_path IS NULL
               AND updated_at >= DATE('now', 'localtime', ?1)
             GROUP BY d
             ORDER BY d",
        )?;
        let offset = format!("-{} days", days);
        let stats = stmt
            .query_map([&offset], |row| {
                Ok(crate::models::DailyWritingStat {
                    date: row.get(0)?,
                    note_count: row.get(1)?,
                    word_count: row.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(stats)
    }

    /// 某天（本地日期 YYYY-MM-DD）编辑过的笔记。
    ///
    /// 口径和 [`get_writing_trend`](Self::get_writing_trend) 一致：按最后编辑日期算、含日记、
    /// 排除导入笔记，这样点开热力图的格子，列出来的字数加起来就是格子上的数。
    pub fn list_notes_written_on(
        &self,
        date: &str,
    ) -> Result<crate::models::NotesOnDay, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let mut stmt = conn.prepare(
            "SELECT id, title, word_count, is_daily, note_type, updated_at, is_hidden
             FROM notes
             WHERE is_deleted = 0
               AND source_file_path IS NULL
               AND DATE(updated_at) = ?1
             ORDER BY updated_at DESC",
        )?;
        let rows = stmt
            .query_map([date], |row| {
                Ok((
                    crate::models::DayNoteItem {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        word_count: row.get(2)?,
                        is_daily: row.get::<_, i32>(3)? != 0,
                        note_type: row.get(4)?,
                        updated_at: row.get(5)?,
                    },
                    row.get::<_, i32>(6)? != 0,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let hidden_count = rows.iter().filter(|(_, hidden)| *hidden).count();
        let notes = rows
            .into_iter()
            .filter(|(_, hidden)| !hidden)
            .map(|(n, _)| n)
            .collect();
        Ok(crate::models::NotesOnDay {
            notes,
            hidden_count,
        })
    }

    /// 删除配置
    pub fn delete_config(&self, key: &str) -> Result<bool, AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|e| AppError::Custom(e.to_string()))?;
        let affected = conn.execute("DELETE FROM app_config WHERE key = ?1", [key])?;
        Ok(affected > 0)
    }
}
