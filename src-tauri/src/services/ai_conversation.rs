//! AI 会话的整体操作：分叉 / 克隆、整段导出成 Markdown、常驻笔记。
//!
//! 消息的增删由 services::ai 管（发送 / 重新生成 / 编辑重发），这里只放「把会话当一个整体」的操作。
//!
//! 常驻笔记：用户把「行为规范」之类的笔记设为常驻后，**所有会话**（含新建的、智能模式的）
//! 每一轮都带上它的全文。QQ 群反馈 2026-12-27：附加笔记按会话记，第二天新开会话就没了。
//! 存在本机 app_config（笔记 id 是本机的，手机和电脑各设各的）。

use crate::database::Database;
use crate::error::AppError;
use crate::models::{AiConversation, AiMessage};

pub struct ConversationService;

/// 常驻笔记 id 列表（JSON 数组）在 app_config 里的键
const STANDING_NOTES_KEY: &str = "ai.standing_note_ids";

/// 去重但保持顺序
fn dedup_keep_order(ids: impl IntoIterator<Item = i64>) -> Vec<i64> {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

impl ConversationService {
    /// 常驻笔记 id。没设过 / 内容损坏都当空列表，不让对话打不开。
    pub fn standing_note_ids(db: &Database) -> Result<Vec<i64>, AppError> {
        let raw = db.get_config(STANDING_NOTES_KEY)?.unwrap_or_default();
        if raw.trim().is_empty() {
            return Ok(Vec::new());
        }
        match serde_json::from_str::<Vec<i64>>(&raw) {
            Ok(ids) => Ok(dedup_keep_order(ids)),
            Err(e) => {
                log::warn!("[ai] 常驻笔记配置解析失败，按空处理: {}", e);
                Ok(Vec::new())
            }
        }
    }

    /// 整体覆盖常驻笔记列表（去重，保持顺序）
    pub fn set_standing_note_ids(db: &Database, ids: &[i64]) -> Result<Vec<i64>, AppError> {
        let ids = dedup_keep_order(ids.iter().copied());
        let json = serde_json::to_string(&ids)
            .map_err(|e| AppError::Custom(format!("序列化常驻笔记失败: {}", e)))?;
        db.set_config(STANDING_NOTES_KEY, &json)?;
        Ok(ids)
    }

    /// 一轮对话实际要带上的笔记：常驻在前、本会话附加的在后，去重。
    /// 读常驻配置失败时只用本会话的，不让一轮对话因为它失败。
    pub fn context_note_ids(db: &Database, conv: &AiConversation) -> Vec<i64> {
        let standing = Self::standing_note_ids(db).unwrap_or_else(|e| {
            log::warn!("[ai] 读常驻笔记失败，本轮只带会话附加的笔记: {}", e);
            Vec::new()
        });
        dedup_keep_order(standing.into_iter().chain(conv.attached_note_ids.iter().copied()))
    }

    /// 分叉 / 克隆会话。
    ///
    /// - `up_to_message_id = Some(id)`：从这条回答处分叉，新会话只带到这里，标题加「（分叉）」
    /// - `None`：整个克隆，标题加「（副本）」
    pub fn fork(
        db: &Database,
        source_id: i64,
        up_to_message_id: Option<i64>,
    ) -> Result<AiConversation, AppError> {
        let src = db.get_ai_conversation(source_id)?;
        let suffix = if up_to_message_id.is_some() { "（分叉）" } else { "（副本）" };
        db.fork_ai_conversation(source_id, up_to_message_id, &format!("{}{}", src.title, suffix))
    }

    /// 置顶 / 取消置顶
    pub fn set_pinned(db: &Database, conversation_id: i64, pinned: bool) -> Result<(), AppError> {
        db.set_ai_conversation_pinned(conversation_id, pinned)
    }

    /// 整个会话 → Markdown（「复制为 Markdown」用）：`# 标题` + 各轮问答。
    pub fn markdown(db: &Database, conversation_id: i64) -> Result<String, AppError> {
        let conv = db.get_ai_conversation(conversation_id)?;
        let messages = db.list_ai_messages(conversation_id)?;
        Ok(format!("# {}\n\n{}", conv.title, messages_markdown(&messages)).trim_end().to_string() + "\n")
    }
}

/// 各轮问答拼成 Markdown：`## 我` / `## AI` 各带正文。
/// 「存为笔记」和「复制为 Markdown」共用，两处格式保持一致。
///
/// 失败 / 空的回复卡片跳过（出现一段空白的「## AI」只会让人困惑）；
/// system / tool 消息很少见，按引用块兼容输出。
pub fn messages_markdown(messages: &[AiMessage]) -> String {
    let mut md = String::new();
    for msg in messages.iter().filter(|m| super::ai::usable_in_history(m)) {
        let label = match msg.role.as_str() {
            "user" => "## 我",
            "assistant" => "## AI",
            other => {
                md.push_str(&format!("> [{}]\n{}\n\n", other, msg.content));
                continue;
            }
        };
        md.push_str(label);
        md.push_str("\n\n");
        md.push_str(&msg.content);
        md.push_str("\n\n");
    }
    md
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standing_notes_roundtrip_and_merge() {
        let (db, conv_id, _) = setup();
        assert!(ConversationService::standing_note_ids(&db).unwrap().is_empty(), "没设过就是空");

        let saved = ConversationService::set_standing_note_ids(&db, &[8, 3, 8]).unwrap();
        assert_eq!(saved, vec![8, 3], "去重保序");
        assert_eq!(ConversationService::standing_note_ids(&db).unwrap(), vec![8, 3]);

        // 会话附加了 [7, 8]：常驻在前，重复的 8 只算一次
        let conv = db.get_ai_conversation(conv_id).unwrap();
        assert_eq!(ConversationService::context_note_ids(&db, &conv), vec![8, 3, 7]);

        // 新建的会话什么都没附加，也带上常驻的
        let fresh = db.create_ai_conversation("第二天", conv.model_id, None).unwrap();
        assert_eq!(ConversationService::context_note_ids(&db, &fresh), vec![8, 3]);

        // 配置被写坏了不报错，当空
        db.set_config(STANDING_NOTES_KEY, "not json").unwrap();
        assert_eq!(ConversationService::context_note_ids(&db, &conv), vec![7, 8]);
    }

    fn setup() -> (Database, i64, Vec<i64>) {
        let db = Database::init(":memory:").unwrap();
        let model_id = {
            let conn = db.conn_lock().unwrap();
            conn.execute(
                "INSERT INTO ai_models (name, provider, api_url, model_id) VALUES ('m', 'openai', 'http://x', 'gpt')",
                [],
            )
            .unwrap();
            conn.last_insert_rowid()
        };
        let conv = db.create_ai_conversation("学习 Rust", model_id, None).unwrap();
        db.set_conversation_attached_notes(conv.id, &[7, 8]).unwrap();
        let mut ids = vec![];
        for (role, text, skills) in [
            ("user", "所有权是什么", None),
            ("assistant", "回答一", Some(r#"[{"name":"search"}]"#)),
            ("user", "借用呢", None),
            ("assistant", "回答二", None),
        ] {
            let m = db
                .add_ai_message_full(conv.id, role, text, Some("[1]"), skills, None)
                .unwrap();
            ids.push(m.id);
        }
        (db, conv.id, ids)
    }

    #[test]
    fn fork_copies_up_to_message_with_details() {
        let (db, src, ids) = setup();
        let forked = ConversationService::fork(&db, src, Some(ids[1])).unwrap();
        assert_eq!(forked.title, "学习 Rust（分叉）");
        assert_eq!(forked.attached_note_ids, vec![7, 8], "附加笔记要一起带过去");

        let msgs = db.list_ai_messages(forked.id).unwrap();
        assert_eq!(msgs.len(), 2, "只带到分叉点");
        assert_eq!(msgs[0].content, "所有权是什么");
        assert_eq!(msgs[1].content, "回答一");
        assert_eq!(msgs[1].skill_calls.as_deref(), Some(r#"[{"name":"search"}]"#), "执行过程一并复制");
        assert_eq!(msgs[1].references.as_deref(), Some("[1]"));

        assert_eq!(db.list_ai_messages(src).unwrap().len(), 4, "原会话不受影响");
    }

    #[test]
    fn clone_copies_everything() {
        let (db, src, _) = setup();
        let cloned = ConversationService::fork(&db, src, None).unwrap();
        assert_eq!(cloned.title, "学习 Rust（副本）");
        let msgs = db.list_ai_messages(cloned.id).unwrap();
        assert_eq!(
            msgs.iter().map(|m| m.content.as_str()).collect::<Vec<_>>(),
            vec!["所有权是什么", "回答一", "借用呢", "回答二"]
        );
    }

    #[test]
    fn fork_rejects_message_from_other_conversation() {
        let (db, src, _) = setup();
        let other = ConversationService::fork(&db, src, None).unwrap();
        let foreign = db.list_ai_messages(other.id).unwrap()[0].id;
        let before = db.list_ai_conversations().unwrap().len();
        assert!(ConversationService::fork(&db, src, Some(foreign)).is_err());
        assert_eq!(db.list_ai_conversations().unwrap().len(), before, "失败不能留下半个会话");
    }

    #[test]
    fn pinned_conversations_list_first_and_keep_updated_at() {
        let (db, src, _) = setup();
        let other = ConversationService::fork(&db, src, None).unwrap();
        // 克隆出来的是最近更新的，未置顶时排第一
        assert_eq!(db.list_ai_conversations().unwrap()[0].id, other.id);
        assert!(!other.is_pinned, "克隆出的新会话不继承置顶");

        let before = db.get_ai_conversation(src).unwrap().updated_at;
        ConversationService::set_pinned(&db, src, true).unwrap();
        let list = db.list_ai_conversations().unwrap();
        assert_eq!(list[0].id, src, "置顶的排最前");
        assert!(list[0].is_pinned);
        assert_eq!(list[0].updated_at, before, "置顶不改更新时间");

        ConversationService::set_pinned(&db, src, false).unwrap();
        assert_eq!(db.list_ai_conversations().unwrap()[0].id, other.id);
        assert!(ConversationService::set_pinned(&db, 99999, true).is_err());
    }

    #[test]
    fn markdown_has_title_and_turns() {
        let (db, src, _) = setup();
        let md = ConversationService::markdown(&db, src).unwrap();
        assert!(md.starts_with("# 学习 Rust\n\n## 我\n\n所有权是什么\n\n## AI\n\n回答一"));
        assert!(md.ends_with("回答二\n"));
    }
}
