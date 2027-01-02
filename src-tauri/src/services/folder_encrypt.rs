//! v74 加密文件夹
//!
//! 一个文件夹标了 `is_encrypted`：它（含所有子文件夹）里的文本笔记一律加密，之后新建 / 移进来的自动加密。
//! 只是批量套用单篇加密（[`NoteService::encrypt_note`]），共用同一个保险库主密码，不另设密码。
//!
//! 保险库锁着时没法加密：这时新建 / 移入 / 同步进来 / MCP 写进来的笔记先是明文，
//! 解锁那一刻由 [`FolderEncryptService::sweep`] 统一补加密。

use std::path::Path;
use std::sync::RwLock;

use crate::database::Database;
use crate::error::AppError;
use crate::models::VaultStatus;
use crate::services::note::NoteService;
use crate::services::vault::{VaultService, VaultState};

/// 批量加 / 解密的结果：成功几篇、失败几篇（失败的留原状，不影响其他篇）
#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderEncryptResult {
    pub done: usize,
    pub failed: usize,
}

pub struct FolderEncryptService;

impl FolderEncryptService {
    fn require_unlocked(db: &Database, vault: &RwLock<VaultState>) -> Result<(), AppError> {
        match VaultService::status(db, vault)? {
            VaultStatus::Unlocked => Ok(()),
            VaultStatus::Locked => Err(AppError::Custom("保险库已锁定，请先解锁".to_string())),
            VaultStatus::NotSet => Err(AppError::Custom("请先设置主密码".to_string())),
        }
    }

    fn encrypt_many(
        db: &Database,
        vault: &RwLock<VaultState>,
        data_dir: &Path,
        ids: &[i64],
    ) -> FolderEncryptResult {
        let mut r = FolderEncryptResult::default();
        for &id in ids {
            match NoteService::encrypt_note_without_scrub(db, vault, data_dir, id) {
                Ok(()) => r.done += 1,
                Err(e) => {
                    log::warn!("[folder-encrypt] 笔记 {} 加密失败：{}", id, e);
                    r.failed += 1;
                }
            }
        }
        if r.done > 0 {
            NoteService::scrub_after_encrypt(db);
        }
        r
    }

    /// 把隐藏笔记里还是明文的全部加密（隐藏本身不加密，见 `services::hidden_pin`）
    pub fn encrypt_hidden(
        db: &Database,
        vault: &RwLock<VaultState>,
        data_dir: &Path,
    ) -> Result<FolderEncryptResult, AppError> {
        Self::require_unlocked(db, vault)?;
        let ids = db.list_plain_hidden_note_ids()?;
        Ok(Self::encrypt_many(db, vault, data_dir, &ids))
    }

    /// 加密文件夹：打标记 + 把子树里现有的明文笔记全部加密
    pub fn encrypt_folder(
        db: &Database,
        vault: &RwLock<VaultState>,
        data_dir: &Path,
        folder_id: i64,
    ) -> Result<FolderEncryptResult, AppError> {
        Self::require_unlocked(db, vault)?;
        db.set_folder_encrypted(folder_id, true)?;
        let ids = db.list_folder_subtree_note_ids(folder_id, false)?;
        Ok(Self::encrypt_many(db, vault, data_dir, &ids))
    }

    /// 取消文件夹加密：清标记 + 把子树里的加密笔记全部还原成明文。
    ///
    /// 子文件夹自己也标了加密的，不动它的标记，它里面的笔记也不解密（那是另一个加密区）。
    pub fn decrypt_folder(
        db: &Database,
        vault: &RwLock<VaultState>,
        data_dir: &Path,
        folder_id: i64,
    ) -> Result<FolderEncryptResult, AppError> {
        Self::require_unlocked(db, vault)?;
        db.set_folder_encrypted(folder_id, false)?;
        // 祖先还是加密区 → 里面的笔记照样得是加密的，只摘标记、不解密
        if db.is_folder_in_encrypted_tree(folder_id)? {
            return Ok(FolderEncryptResult::default());
        }
        let mut r = FolderEncryptResult::default();
        for id in db.list_folder_subtree_note_ids(folder_id, true)? {
            // 笔记所在的子文件夹仍是加密区 → 保留加密
            let note = match db.get_note(id)? {
                Some(n) => n,
                None => continue,
            };
            if let Some(fid) = note.folder_id {
                if db.is_folder_in_encrypted_tree(fid)? {
                    continue;
                }
            }
            match NoteService::disable_encrypt(db, vault, data_dir, id) {
                Ok(()) => r.done += 1,
                Err(e) => {
                    log::warn!("[folder-encrypt] 笔记 {} 解密失败：{}", id, e);
                    r.failed += 1;
                }
            }
        }
        Ok(r)
    }

    /// 新建 / 移入之后调：笔记落在加密区、还是明文、保险库已解锁 → 加密。
    ///
    /// 返回是否加密了。锁着就先不动（解锁时 sweep 补），也不报错：建笔记 / 移动本身不能因此失败。
    pub fn ensure_note_encrypted(
        db: &Database,
        vault: &RwLock<VaultState>,
        data_dir: &Path,
        note_id: i64,
    ) -> bool {
        let note = match db.get_note(note_id) {
            Ok(Some(n)) => n,
            _ => return false,
        };
        if note.is_encrypted || note.note_type == "whiteboard" {
            return false;
        }
        let Some(fid) = note.folder_id else {
            return false;
        };
        if !db.is_folder_in_encrypted_tree(fid).unwrap_or(false) {
            return false;
        }
        if !matches!(VaultService::status(db, vault), Ok(VaultStatus::Unlocked)) {
            return false;
        }
        match NoteService::encrypt_note(db, vault, data_dir, note_id) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("[folder-encrypt] 笔记 {} 自动加密失败：{}", note_id, e);
                false
            }
        }
    }

    /// 解锁后补加密：所有加密区里还是明文的笔记（锁着时新建 / 同步来的 / MCP 写的）
    pub fn sweep(
        db: &Database,
        vault: &RwLock<VaultState>,
        data_dir: &Path,
    ) -> Result<FolderEncryptResult, AppError> {
        if !matches!(VaultService::status(db, vault)?, VaultStatus::Unlocked) {
            return Ok(FolderEncryptResult::default());
        }
        let ids = db.list_plain_notes_in_encrypted_folders()?;
        Ok(Self::encrypt_many(db, vault, data_dir, &ids))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::NoteInput;

    /// 测试用临时目录，drop 时删掉
    struct TmpDir(std::path::PathBuf);
    impl TmpDir {
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn setup() -> (Database, RwLock<VaultState>, TmpDir) {
        let db = Database::init(":memory:").expect("init db");
        let vault = RwLock::new(VaultState::default());
        VaultService::setup(&db, &vault, "test-password").expect("vault setup");
        let dir = std::env::temp_dir().join(format!("kb-folder-enc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("tempdir");
        (db, vault, TmpDir(dir))
    }

    fn note(db: &Database, folder: Option<i64>, body: &str) -> i64 {
        db.create_note(&NoteInput { title: "t".into(), content: body.into(), folder_id: folder })
            .expect("create note")
            .id
    }

    fn is_enc(db: &Database, id: i64) -> bool {
        db.get_note_is_encrypted(id).expect("flag")
    }

    #[test]
    fn encrypt_folder_covers_subfolders_and_decrypt_restores() {
        let (db, vault, dir) = setup();
        let f = db.create_folder("密", None).unwrap().id;
        let sub = db.create_folder("子", Some(f)).unwrap().id;
        let other = db.create_folder("别的", None).unwrap().id;
        let a = note(&db, Some(f), "正文 A");
        let b = note(&db, Some(sub), "正文 B");
        let c = note(&db, Some(other), "正文 C");

        let r = FolderEncryptService::encrypt_folder(&db, &vault, dir.path(), f).unwrap();
        assert_eq!(r.done, 2);
        assert!(is_enc(&db, a) && is_enc(&db, b), "文件夹及子文件夹的笔记都加密");
        assert!(!is_enc(&db, c), "别的文件夹不动");
        assert!(!db.get_note(a).unwrap().unwrap().content.contains("正文"), "content 不留明文");

        let r = FolderEncryptService::decrypt_folder(&db, &vault, dir.path(), f).unwrap();
        assert_eq!(r.done, 2);
        assert_eq!(db.get_note(b).unwrap().unwrap().content, "正文 B");
        assert!(!db.is_folder_in_encrypted_tree(sub).unwrap());
    }

    #[test]
    fn locked_vault_refuses_and_new_notes_are_swept_after_unlock() {
        let (db, vault, dir) = setup();
        let f = db.create_folder("密", None).unwrap().id;
        FolderEncryptService::encrypt_folder(&db, &vault, dir.path(), f).unwrap();

        VaultService::lock(&vault).unwrap();
        assert!(FolderEncryptService::encrypt_folder(&db, &vault, dir.path(), f).is_err());
        // 锁着时新建：先是明文，ensure 不报错也不加密
        let n = note(&db, Some(f), "锁着时写的");
        assert!(!FolderEncryptService::ensure_note_encrypted(&db, &vault, dir.path(), n));
        assert!(!is_enc(&db, n));

        VaultService::unlock(&db, &vault, "test-password").unwrap();
        let r = FolderEncryptService::sweep(&db, &vault, dir.path()).unwrap();
        assert_eq!(r.done, 1);
        assert!(is_enc(&db, n), "解锁后补加密");
    }

    #[test]
    fn moved_in_note_is_encrypted_when_unlocked() {
        let (db, vault, dir) = setup();
        let f = db.create_folder("密", None).unwrap().id;
        let sub = db.create_folder("子", Some(f)).unwrap().id;
        FolderEncryptService::encrypt_folder(&db, &vault, dir.path(), f).unwrap();
        let n = note(&db, None, "外面的");
        db.move_note_to_folder(n, Some(sub)).unwrap();
        assert!(FolderEncryptService::ensure_note_encrypted(&db, &vault, dir.path(), n));
        assert!(is_enc(&db, n));
    }

    #[test]
    fn decrypting_child_inside_encrypted_parent_keeps_notes_encrypted() {
        let (db, vault, dir) = setup();
        let f = db.create_folder("密", None).unwrap().id;
        let sub = db.create_folder("子", Some(f)).unwrap().id;
        let n = note(&db, Some(sub), "x");
        FolderEncryptService::encrypt_folder(&db, &vault, dir.path(), f).unwrap();
        db.set_folder_encrypted(sub, true).unwrap();
        FolderEncryptService::decrypt_folder(&db, &vault, dir.path(), sub).unwrap();
        assert!(is_enc(&db, n), "父文件夹仍加密，子文件夹取消标记不应解密");
    }

    #[test]
    fn encrypt_hidden_only_touches_hidden_plain_text_notes() {
        let (db, vault, dir) = setup();
        let hidden = note(&db, None, "藏起来的");
        let visible = note(&db, None, "看得见的");
        let board = note(&db, None, "{}");
        db.set_note_hidden(hidden, true).unwrap();
        db.set_note_hidden(board, true).unwrap();
        db.conn_lock()
            .unwrap()
            .execute("UPDATE notes SET note_type = 'whiteboard' WHERE id = ?1", [board])
            .unwrap();

        let r = FolderEncryptService::encrypt_hidden(&db, &vault, dir.path()).unwrap();
        assert_eq!((r.done, r.failed), (1, 0));
        assert!(is_enc(&db, hidden) && !is_enc(&db, visible) && !is_enc(&db, board));
        assert!(db.list_plain_hidden_note_ids().unwrap().is_empty());

        VaultService::lock(&vault).unwrap();
        assert!(FolderEncryptService::encrypt_hidden(&db, &vault, dir.path()).is_err());
    }

    /// 加密后整个库文件（含 WAL）里都不该再搜到原文：正文、历史版本、全文索引
    #[test]
    fn encrypting_leaves_no_plaintext_in_db_file() {
        let dir = TmpDir(std::env::temp_dir().join(format!("kb-enc-residue-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(dir.path()).unwrap();
        let path = dir.path().join("t.db");
        let contains = |needle: &str| {
            ["t.db", "t.db-wal"].iter().any(|f| {
                std::fs::read(dir.path().join(f))
                    .map(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
                    .unwrap_or(false)
            })
        };
        let db = Database::init(path.to_str().unwrap()).unwrap();
        let vault = RwLock::new(VaultState::default());
        VaultService::setup(&db, &vault, "test-password").unwrap();
        // 正文要够长，才会用到溢出页
        let body = |w: &str| format!("{w} ").repeat(1500);
        let n = note(&db, None, &body("oldsecretzq"));
        for i in 0..20 {
            note(&db, None, &format!("别的笔记 {i}"));
        }
        NoteService::update(
            &db,
            n,
            &NoteInput { title: "t".into(), content: body("newsecretzq"), folder_id: None },
        )
        .unwrap();
        assert_eq!(db.list_note_snapshots(n, None).unwrap().len(), 1, "前提：有一份明文历史版本");
        assert!(contains("oldsecretzq") && contains("newsecretzq"), "前提：加密前搜得到");

        NoteService::encrypt_note(&db, &vault, dir.path(), n).unwrap();
        assert!(db.list_note_snapshots(n, None).unwrap().is_empty());
        assert!(!contains("oldsecretzq"), "历史版本残留");
        assert!(!contains("newsecretzq"), "正文残留");
        assert!(NoteService::decrypt_note(&db, &vault, n).unwrap().contains("newsecretzq"));
    }

    /// 老版本加密时没删历史版本：重新打开库时补清，没加密的笔记不受影响
    #[test]
    fn reopening_purges_old_snapshots_of_encrypted_notes() {
        let dir = TmpDir(std::env::temp_dir().join(format!("kb-enc-purge-{}", uuid::Uuid::new_v4())));
        std::fs::create_dir_all(dir.path()).unwrap();
        let path = dir.path().join("t.db");
        let (enc, plain) = {
            let db = Database::init(path.to_str().unwrap()).unwrap();
            let (enc, plain) = (note(&db, None, "a"), note(&db, None, "b"));
            db.enable_note_encryption(enc, "🔒 已加密", b"blob").unwrap();
            db.insert_note_snapshot(enc, "加密前的明文", "auto", None).unwrap();
            db.insert_note_snapshot(plain, "普通历史", "auto", None).unwrap();
            (enc, plain)
        };
        let db = Database::init(path.to_str().unwrap()).unwrap();
        assert!(db.list_note_snapshots(enc, None).unwrap().is_empty());
        assert_eq!(db.list_note_snapshots(plain, None).unwrap().len(), 1);
    }

    #[test]
    fn saving_encrypted_note_reencrypts_and_never_stores_plaintext() {
        let (db, vault, dir) = setup();
        let n = note(&db, None, "原文");
        NoteService::encrypt_note(&db, &vault, dir.path(), n).unwrap();

        // 解锁：新正文进密文，content 仍是占位
        let saved = NoteService::update_with_vault(
            &db,
            &vault,
            n,
            &NoteInput { title: "新标题".into(), content: "改过的正文".into(), folder_id: None },
        )
        .unwrap();
        assert_eq!(saved.title, "新标题");
        assert!(saved.is_encrypted);
        assert!(!saved.content.contains("改过的正文"));
        assert_eq!(NoteService::decrypt_note(&db, &vault, n).unwrap(), "改过的正文");

        // 只改标题（传回占位符）：密文不动
        NoteService::update_with_vault(
            &db,
            &vault,
            n,
            &NoteInput { title: "再改标题".into(), content: saved.content.clone(), folder_id: None },
        )
        .unwrap();
        assert_eq!(NoteService::decrypt_note(&db, &vault, n).unwrap(), "改过的正文");

        // 锁着：拒绝，库里不留明文
        VaultService::lock(&vault).unwrap();
        let err = NoteService::update_with_vault(
            &db,
            &vault,
            n,
            &NoteInput { title: "x".into(), content: "锁着时偷偷写".into(), folder_id: None },
        );
        assert!(err.is_err());
        let row = db.get_note(n).unwrap().unwrap();
        assert!(!row.content.contains("偷偷写") && row.title == "再改标题");
    }
}
