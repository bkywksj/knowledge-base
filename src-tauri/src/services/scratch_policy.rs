//! 「临时打开」的外部 .md（notes.is_scratch = 1）怎么对待：要不要同步到其它设备、要不要存历史版本。
//!
//! 用户反馈：只是双击打开一个 .md 看看、顺手改了几处，这些改动也被记成历史版本、推到了手机上。
//! 临时文件的「本体」是磁盘上的原文件（改动照常写回），它不是知识库内容，所以两项默认都关：
//! - 不同步：本机的临时笔记不出现在推送的 manifest 里，远端已有的旧副本也不拉回来覆盖本地
//!   （不去远端删除 —— 之前同步过去的留在对端，免得误删）。「转正」成正式笔记后照常同步
//! - 不存历史版本：自动快照跳过临时笔记（用户手动「存档当前版本」不受影响）
//!
//! 用户可以在设置里打开，恢复以前的行为。

use crate::database::Database;
use crate::error::AppError;

pub const KEY_SYNC: &str = "scratch.sync";
pub const KEY_SNAPSHOT: &str = "scratch.snapshot";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScratchPolicy {
    /// 临时打开的文件同步到其它设备
    pub sync: bool,
    /// 临时打开的文件自动保存历史版本
    pub snapshot: bool,
}

fn flag(db: &Database, key: &str) -> bool {
    db.get_config(key).ok().flatten().as_deref() == Some("1")
}

pub fn get(db: &Database) -> ScratchPolicy {
    ScratchPolicy { sync: flag(db, KEY_SYNC), snapshot: flag(db, KEY_SNAPSHOT) }
}

pub fn set(db: &Database, p: &ScratchPolicy) -> Result<(), AppError> {
    db.set_config(KEY_SYNC, if p.sync { "1" } else { "0" })?;
    db.set_config(KEY_SNAPSHOT, if p.snapshot { "1" } else { "0" })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_off_and_persisted() {
        let db = Database::init(":memory:").unwrap();
        assert_eq!(get(&db), ScratchPolicy { sync: false, snapshot: false }, "默认都关");
        set(&db, &ScratchPolicy { sync: true, snapshot: false }).unwrap();
        assert_eq!(get(&db), ScratchPolicy { sync: true, snapshot: false });
    }
}
