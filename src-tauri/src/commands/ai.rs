use tauri::State;
use tokio::sync::watch;

use crate::models::{
    AiConversation, AiMessage, AiModel, AiModelInput, AiModelTestResult, AiRecognizedTask,
    AttachmentPreview,
    DraftNoteRequest, DraftNoteResponse, ExcelPreview, MessageAttachment, Note, NoteInput,
    PlanFromExcelRequest, PlanFromGoalRequest, PlanFromGoalResponse, PlanTodayRequest,
    PlanTodayResponse, TaskSuggestion,
};
use crate::services::ai::AiService;
use crate::services::model_service;
use crate::state::AppState;

// ─── AI 模型 Commands ────────────────────────

/// 擦掉返回给前端的 API Key 明文（P0-1b）。
///
/// `has_api_key` 已由 DAO 层算好，前端据此显示"已保存 / 未配置"即可。
///
/// **为什么在 Command 层擦而不是更底层**：`services/ai.rs` 有 16 处
/// `db.get_ai_model()` 拿明文去调服务商，底层擦掉那些全得改且极易漏。
/// Command 层是"数据离开 Rust 进程"的唯一出口，在这里擦既完整又不影响内部使用。
fn sanitize_model(mut m: AiModel) -> AiModel {
    m.api_key = None;
    m
}

/// 获取所有 AI 模型（不含 Key 明文）
#[tauri::command]
pub fn list_ai_models(state: State<'_, AppState>) -> Result<Vec<AiModel>, String> {
    state
        .db
        .list_ai_models()
        .map(|v| v.into_iter().map(sanitize_model).collect())
        .map_err(|e| e.to_string())
}

/// 创建 AI 模型
#[tauri::command]
pub fn create_ai_model(state: State<'_, AppState>, input: AiModelInput) -> Result<AiModel, String> {
    state
        .db
        .create_ai_model(&input)
        .map(sanitize_model)
        .map_err(|e| e.to_string())
}

/// 更新 AI 模型。
///
/// `input.api_key` 是三态：字段缺失 = 保持原值，`""` = 清除，其它 = 替换
/// （见 `AiModelInput::api_key`）。
#[tauri::command]
pub fn update_ai_model(
    state: State<'_, AppState>,
    id: i64,
    input: AiModelInput,
) -> Result<AiModel, String> {
    state
        .db
        .update_ai_model(id, &input)
        .map(sanitize_model)
        .map_err(|e| e.to_string())
}

/// 取某个模型的 API Key 明文。
///
/// **仅供"分享配置"这类用户显式发起的导出使用** —— 平时列表/详情一律不带明文
/// （见 [`sanitize_model`]）。单独开一个 Command 而不是让 list 带上，
/// 是为了让"明文离开进程"这件事在代码里有唯一、可审计的入口。
#[tauri::command]
pub fn get_ai_model_api_key(state: State<'_, AppState>, id: i64) -> Result<Option<String>, String> {
    state
        .db
        .get_ai_model(id)
        .map(|m| m.api_key)
        .map_err(|e| e.to_string())
}

/// 测试**已保存**模型的连通性（按 id）。
///
/// 与 [`test_ai_model`] 的分工：那个收完整 input，供"还没保存的新模型"在 Modal 里试；
/// 这个按 id 取库里的明文自测，供列表里已存在的模型用 —— 因为前端已经拿不到明文了。
#[tauri::command]
pub async fn test_saved_ai_model(
    state: State<'_, AppState>,
    id: i64,
) -> Result<AiModelTestResult, String> {
    let m = state.db.get_ai_model(id).map_err(|e| e.to_string())?;
    let input = AiModelInput {
        name: m.name,
        provider: m.provider,
        api_url: m.api_url,
        api_key: m.api_key,
        model_id: m.model_id,
        max_context: Some(Some(m.max_context)),
        // 连通性测试固定发 max_tokens=1，用不到这些值；给 None 表示"不改动"
        max_tokens: None,
        limits_source: None,
        max_output: None,
    };
    AiService::test_model_connection(&input)
        .await
        .map_err(|e| e.to_string())
}

/// 删除 AI 模型
#[tauri::command]
pub fn delete_ai_model(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    state.db.delete_ai_model(id).map_err(|e| e.to_string())
}

/// 设置默认 AI 模型
#[tauri::command]
pub fn set_default_ai_model(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    state.db.set_default_ai_model(id).map_err(|e| e.to_string())
}

/// 测试 AI 模型连通性。
///
/// 入参用 `AiModelInput` 而非 id：用户在「添加模型」Modal 还没保存时也能先点测试，
/// 避免必须先保存一次才能验证。
#[tauri::command]
pub async fn test_ai_model(input: AiModelInput) -> Result<AiModelTestResult, String> {
    AiService::test_model_connection(&input)
        .await
        .map_err(|e| e.to_string())
}

/// 服务商预置（ai-profile crate 全量，OpenAI 兼容与 Anthropic 协议都有）。静态数据，不含任何密钥。
#[tauri::command]
pub fn list_ai_provider_presets() -> Vec<ai_profile::ProviderPreset> {
    model_service::presets()
}

/// 「获取」：零成本验证地址与密钥，拿回已清洗的模型清单与端点上报的限额。
///
/// 失败走返回值（`ok: false` + 结构化原因），界面按原因给动作；只有读库 / 解密这类真异常走 `Err`。
///
/// `saved_id` 是给**编辑已有模型**用的：Key 保存后前端就拿不到明文了（只回 `has_api_key`），
/// 用户不重新输入时，这里按 id 去库里取明文补上 —— 否则一改别的字段再点获取就 401。
/// 表单里现填了 Key 就优先用现填的（用户可能正是在换 Key）。
#[tauri::command]
pub async fn verify_ai_model_endpoint(
    state: State<'_, AppState>,
    provider: String,
    api_url: String,
    api_key: Option<String>,
    model_id: Option<String>,
    saved_id: Option<i64>,
) -> Result<model_service::VerifyOutcome, String> {
    let typed = api_key.filter(|k| !k.trim().is_empty());
    let effective = match (typed, saved_id) {
        (Some(k), _) => Some(k),
        (None, Some(id)) => state.db.get_ai_model(id).map_err(|e| e.to_string())?.api_key,
        (None, None) => None,
    };
    model_service::verify(
        &provider,
        &api_url,
        effective.as_deref(),
        model_id.as_deref().unwrap_or(""),
    )
    .await
    .map_err(|e| e.to_string())
}

/// 解析 ai.profile（单条或多条打包），已换成 ai_models 字段口径。
///
/// 🔴 返回值含明文密钥（导入要用），只回给「导入配置」弹窗。
#[tauri::command]
pub fn parse_ai_profile_text(text: String) -> Result<model_service::ImportedAiModels, String> {
    model_service::parse_ai_profile(&text).map_err(|e| e.to_string())
}

/// 生成 ai.profile 文本。密钥由调用方传入（分享流程已经显式取过一次明文）。
///
/// `provider` 决定写进去的协议（Anthropic 档写 anthropic）；不传按 OpenAI 兼容。
#[tauri::command]
pub fn ai_model_to_ai_profile(
    name: String,
    api_url: String,
    api_key: String,
    model_id: String,
    provider: Option<String>,
) -> String {
    model_service::to_ai_profile(
        provider.as_deref().unwrap_or(ai_profile::preset::CUSTOM_PRESET_KEY),
        &name,
        &api_url,
        &api_key,
        &model_id,
    )
}

/// 旧版本（v1.64.0 及以前）导出的模型配置 → 新口径。只给没有 `api_url_verbatim` 标记的导入用。
#[tauri::command]
pub fn fix_legacy_ai_model(
    provider: String,
    api_url: String,
    max_context: Option<i64>,
) -> model_service::LegacyAiModelFix {
    model_service::fix_legacy_ai_model(&provider, &api_url, max_context)
}

// ─── AI 对话 Commands ────────────────────────

/// 获取所有对话
#[tauri::command]
pub fn list_ai_conversations(state: State<'_, AppState>) -> Result<Vec<AiConversation>, String> {
    state.db.list_ai_conversations().map_err(|e| e.to_string())
}

/// 创建对话
#[tauri::command]
pub fn create_ai_conversation(
    state: State<'_, AppState>,
    title: Option<String>,
    model_id: Option<i64>,
    scope_folder_id: Option<i64>,
) -> Result<AiConversation, String> {
    let title = title.unwrap_or_else(|| "新对话".to_string());
    let model_id = match model_id {
        Some(id) => id,
        None => {
            state
                .db
                .get_default_ai_model()
                .map_err(|e| e.to_string())?
                .id
        }
    };
    state
        .db
        .create_ai_conversation(&title, model_id, scope_folder_id)
        .map_err(|e| e.to_string())
}

/// 删除对话
#[tauri::command]
pub fn delete_ai_conversation(state: State<'_, AppState>, id: i64) -> Result<(), String> {
    state
        .db
        .delete_ai_conversation(id)
        .map_err(|e| e.to_string())
}

/// 批量清理对话：older_than_days = None 清空全部；= Some(N) 清理 N 天前。返回删除条数。
#[tauri::command]
pub fn delete_ai_conversations_before(
    state: State<'_, AppState>,
    older_than_days: Option<i64>,
) -> Result<usize, String> {
    state
        .db
        .delete_ai_conversations_before(older_than_days)
        .map_err(|e| e.to_string())
}

/// 重命名对话
#[tauri::command]
pub fn rename_ai_conversation(
    state: State<'_, AppState>,
    id: i64,
    title: String,
) -> Result<(), String> {
    state
        .db
        .rename_ai_conversation(id, &title)
        .map_err(|e| e.to_string())
}

/// 切换对话使用的 AI 模型
#[tauri::command]
pub fn update_ai_conversation_model(
    state: State<'_, AppState>,
    id: i64,
    model_id: i64,
) -> Result<(), String> {
    state
        .db
        .update_ai_conversation_model(id, model_id)
        .map_err(|e| e.to_string())
}

/// 设置对话挂载的笔记列表（A 方向：选 N 篇笔记 → 强制塞进对话上下文）
///
/// 注意：每次调用都是**全量覆盖**，前端需要把"完整的最新选中列表"传过来；
/// 撤销某篇只挂载就是重新发一次去掉它的列表。
#[tauri::command]
pub fn set_ai_conversation_attached_notes(
    state: State<'_, AppState>,
    conversation_id: i64,
    note_ids: Vec<i64>,
) -> Result<(), String> {
    state
        .db
        .set_conversation_attached_notes(conversation_id, &note_ids)
        .map_err(|e| e.to_string())
}

/// 设置对话的 RAG 文件夹范围（AI 页"附加文件夹"按钮）。
/// scope_folder_id = None 清除范围，恢复全库检索。
#[tauri::command]
pub fn set_ai_conversation_scope_folder(
    state: State<'_, AppState>,
    conversation_id: i64,
    scope_folder_id: Option<i64>,
) -> Result<(), String> {
    state
        .db
        .set_conversation_scope_folder(conversation_id, scope_folder_id)
        .map_err(|e| e.to_string())
}

/// 设置对话的角色预设（AI 页顶部"角色"下拉）。
/// preset_id = None 取消角色，恢复默认助手身份。
#[tauri::command]
pub fn set_ai_conversation_preset(
    state: State<'_, AppState>,
    conversation_id: i64,
    preset_id: Option<i64>,
) -> Result<(), String> {
    state
        .db
        .set_conversation_preset(conversation_id, preset_id)
        .map_err(|e| e.to_string())
}

/// 常驻笔记：所有会话每一轮都带上全文（本机设置，手机和电脑各设各的）
#[tauri::command]
pub fn get_ai_standing_notes(state: State<'_, AppState>) -> Result<Vec<i64>, String> {
    crate::services::ai_conversation::ConversationService::standing_note_ids(&state.db)
        .map_err(|e| e.to_string())
}

/// 整体覆盖常驻笔记列表，返回去重后的实际列表
#[tauri::command]
pub fn set_ai_standing_notes(
    state: State<'_, AppState>,
    note_ids: Vec<i64>,
) -> Result<Vec<i64>, String> {
    crate::services::ai_conversation::ConversationService::set_standing_note_ids(&state.db, &note_ids)
        .map_err(|e| e.to_string())
}

// ─── AI 消息 Commands ────────────────────────

/// 获取对话消息列表
#[tauri::command]
pub fn list_ai_messages(
    state: State<'_, AppState>,
    conversation_id: i64,
) -> Result<Vec<AiMessage>, String> {
    state
        .db
        .list_ai_messages(conversation_id)
        .map_err(|e| e.to_string())
}

/// 删除会话里从某条消息起（含）的所有消息，返回删除条数
///
/// 给「重新生成 / 编辑重发」用：前端传那一轮提问的 id，连同它之后的回答一起撤掉，
/// 再用原文或改过的文字重新 `send_ai_message`。
#[tauri::command]
pub fn delete_ai_messages_from(
    state: State<'_, AppState>,
    conversation_id: i64,
    from_message_id: i64,
) -> Result<usize, String> {
    AiService::truncate_conversation_from(&state.db, conversation_id, from_message_id)
        .map_err(|e| e.to_string())
}

/// 发送消息并流式获取 AI 回复
///
/// `use_skills=Some(true)` 时走 Skills 框架（T-004）：
/// - AI 可调 search_notes / get_note / list_tags / find_related / get_today_tasks
/// - 自动关闭 RAG（AI 自己调 search_notes 替代预拼 context）
/// - 仅 OpenAI 兼容协议族支持；Ollama 会返回错误
///
/// `use_skills` 省略或 false 时：走原 `chat_stream` 路径，`use_rag` 默认 true。
#[tauri::command]
pub async fn send_ai_message(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    conversation_id: i64,
    message: String,
    use_rag: Option<bool>,
    use_skills: Option<bool>,
    attachments: Option<Vec<MessageAttachment>>,
) -> Result<(), String> {
    let use_skills = use_skills.unwrap_or(false);
    let use_rag = use_rag.unwrap_or(true);

    // 拼附件区到 user message 前；无附件时等价原 message
    let final_message = crate::services::ai::build_message_with_attachments(
        &message,
        attachments.as_deref().unwrap_or(&[]),
    );

    // 创建取消信号。P2：Arc<Sender> 存活于本命令作用域直到流结束，避免被同会话后续
    // insert 覆盖后 drop 导致旧流 Receiver 空转；注册进该会话的 Vec 而非覆盖单值。
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_tx = std::sync::Arc::new(cancel_tx);
    {
        let mut cancel_map = state.ai_cancel.lock().map_err(|e| e.to_string())?;
        cancel_map
            .entry(conversation_id)
            .or_default()
            .push(cancel_tx.clone());
    }

    let db = &state.db;
    let result = if use_skills {
        AiService::chat_stream_with_skills(app, db, conversation_id, &final_message, cancel_rx)
            .await
    } else {
        AiService::chat_stream(app, db, conversation_id, &final_message, use_rag, cancel_rx).await
    };

    // 清理取消信号：只移除本次自己的 Sender（按 Arc 指针相等），不误删同会话其他在途流。
    {
        let mut cancel_map = state.ai_cancel.lock().map_err(|e| e.to_string())?;
        if let Some(senders) = cancel_map.get_mut(&conversation_id) {
            senders.retain(|t| !std::sync::Arc::ptr_eq(t, &cancel_tx));
            if senders.is_empty() {
                cancel_map.remove(&conversation_id);
            }
        }
    }

    result.map_err(|e| e.to_string())
}

/// 取消正在生成的 AI 回复
#[tauri::command]
pub fn cancel_ai_generation(
    state: State<'_, AppState>,
    conversation_id: i64,
) -> Result<(), String> {
    let cancel_map = state.ai_cancel.lock().map_err(|e| e.to_string())?;
    // 对该会话所有在途流式生成发取消信号
    if let Some(senders) = cancel_map.get(&conversation_id) {
        for tx in senders {
            let _ = tx.send(true);
        }
    }
    Ok(())
}

// ─── AI 写作辅助 Commands ────────────────────

/// AI 写作辅助（续写/总结/改写/翻译等）
/// action: continue / summarize / rewrite / translate_en / translate_zh / expand / shorten
#[tauri::command]
pub async fn ai_write_assist(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    action: String,
    selected_text: String,
    context: Option<String>,
) -> Result<(), String> {
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_tx = std::sync::Arc::new(cancel_tx);

    // 用固定 key -1 作为写作辅助的取消信号（P2：同上，注册进 Vec 且存活至结束）
    {
        let mut cancel_map = state.ai_cancel.lock().map_err(|e| e.to_string())?;
        cancel_map.entry(-1).or_default().push(cancel_tx.clone());
    }

    let db = &state.db;
    let result = AiService::write_assist(
        app,
        db,
        &action,
        &selected_text,
        &context.unwrap_or_default(),
        cancel_rx,
    )
    .await;

    {
        let mut cancel_map = state.ai_cancel.lock().map_err(|e| e.to_string())?;
        if let Some(senders) = cancel_map.get_mut(&-1) {
            senders.retain(|t| !std::sync::Arc::ptr_eq(t, &cancel_tx));
            if senders.is_empty() {
                cancel_map.remove(&-1);
            }
        }
    }

    result.map_err(|e| e.to_string())
}

/// 根据选区 + 上下文，向 AI 拿一条"最有用"的处理指令建议
/// 给前端"自定义提问" Popover 输入框下方做提示气泡用，一次性返回，不走流式
#[tauri::command]
pub async fn ai_suggest_prompt(
    state: State<'_, AppState>,
    selected_text: String,
    context: Option<String>,
) -> Result<String, String> {
    AiService::suggest_prompt(&state.db, &selected_text, &context.unwrap_or_default())
        .await
        .map_err(|e| e.to_string())
}

/// 取消写作辅助生成
#[tauri::command]
pub fn cancel_ai_write_assist(state: State<'_, AppState>) -> Result<(), String> {
    let cancel_map = state.ai_cancel.lock().map_err(|e| e.to_string())?;
    if let Some(senders) = cancel_map.get(&-1) {
        for tx in senders {
            let _ = tx.send(true);
        }
    }
    Ok(())
}

// ─── T-005 AI 规划今日待办 Commands ────────────

/// AI 规划今日待办
///
/// 聚合昨日/今日 daily 笔记 + 昨日未完成任务 + 今日已有任务 + 用户目标 → 喂 AI
/// → 返回 3~7 条建议（未写入）。前端展示后用户勾选/编辑才通过 `create_task` 落库。
///
/// 非流式：`response_format: json_object` 要完整响应；典型耗时 5~15 秒。
#[tauri::command]
pub async fn ai_plan_today(
    state: State<'_, AppState>,
    request: PlanTodayRequest,
) -> Result<PlanTodayResponse, String> {
    let db = &state.db;
    AiService::plan_today(db, request)
        .await
        .map_err(|e| e.to_string())
}

/// 把一段自然语言（通常是语音转写结果）抽取成一条结构化任务建议。
///
/// 用于「语音快速捕获」场景：用户说『明天下午三点开会，提前半小时提醒』，
/// 后端调默认 AI 模型解析成 TaskSuggestion。建议未落库；调用方拿到后通常直接
/// `taskApi.create()` 入库或弹确认 Modal 让用户编辑。
///
/// 非流式；典型耗时 2-6 秒。
#[tauri::command]
pub async fn ai_extract_task_from_text(
    state: State<'_, AppState>,
    text: String,
) -> Result<TaskSuggestion, String> {
    AiService::extract_task_from_text(&state.db, &text)
        .await
        .map_err(|e| e.to_string())
}

/// AI 识别一段通知 / 消息 → 结构化待办（含时间段、地点、子任务），只回填表单不落库
#[tauri::command]
pub async fn ai_recognize_task(
    state: State<'_, AppState>,
    text: String,
) -> Result<AiRecognizedTask, String> {
    AiService::recognize_task(&state.db, &text)
        .await
        .map_err(|e| e.to_string())
}

/// 目标驱动 AI 智能规划：把一个长期目标拆成多条可执行待办 + 阶段里程碑
///
/// 与 `ai_plan_today` 区别：本方法不依赖历史笔记，按 `horizon_days` 跨度展开。
/// 返回的 `batchId` 必须由前端在批量落库时透传到每条任务的 `source_batch_id`，
/// 后续可用 `undo_task_batch(batch_id)` 一键撤销整批。
///
/// 非流式；典型耗时 10~30 秒（任务条数较多）。
#[tauri::command]
pub async fn ai_plan_from_goal(
    state: State<'_, AppState>,
    request: PlanFromGoalRequest,
) -> Result<PlanFromGoalResponse, String> {
    let db = &state.db;
    AiService::plan_from_goal(db, request)
        .await
        .map_err(|e| e.to_string())
}

/// 一键撤销某次 AI 智能规划生成的所有任务（按 source_batch_id 删除）
///
/// 返回删除的任务条数；批次不存在或已被删完时返回 0。task_links 由数据库
/// ON DELETE CASCADE 自动清理。
#[tauri::command]
pub fn undo_task_batch(state: State<'_, AppState>, batch_id: String) -> Result<usize, String> {
    state
        .db
        .delete_tasks_by_batch(&batch_id)
        .map_err(|e| e.to_string())
}

/// Excel 文件 → AI 智能规划
///
/// 用户通过 Tauri dialog 选一个 Excel/ODS 文件，传文件绝对路径过来；
/// 后端用 calamine 解析后喂给 AI，输出与 ai_plan_from_goal 相同的结构（含 batch_id）。
/// 大文件会自动截断并通过 response.warnings 返回友好提示。
/// 仅桌面端：calamine Excel 解析器在 Android target 编译失败
#[cfg(desktop)]
#[tauri::command]
pub async fn ai_plan_from_excel(
    state: State<'_, AppState>,
    request: PlanFromExcelRequest,
) -> Result<PlanFromGoalResponse, String> {
    let db = &state.db;
    AiService::plan_from_excel(db, request)
        .await
        .map_err(|e| e.to_string())
}

/// 通用 Excel 附件解析（保留作为兼容入口；新代码请用 ai_parse_attachment）。
/// 仅桌面端：calamine 在 Android target 编译失败
#[cfg(desktop)]
#[tauri::command]
pub fn ai_parse_excel(file_path: String) -> Result<ExcelPreview, String> {
    AiService::parse_excel_attachment(&file_path).map_err(|e| e.to_string())
}

/// 通用附件解析（路线 A）。后端按扩展名自动分发到 Excel / PDF / Text 解析器，
/// 返回 tagged AttachmentPreview。前端用同一个 Command 即可处理多类型，
/// dialog 选完文件直接传路径过来。
#[tauri::command]
pub fn ai_parse_attachment(file_path: String) -> Result<AttachmentPreview, String> {
    AiService::parse_attachment_auto(&file_path).map_err(|e| e.to_string())
}

// ─── T-006 AI 写笔记并归档 Commands ─────────

/// AI 生成笔记草稿 + 建议归档目录
///
/// 返回 `{title, content, folderPath, reason}`，未落库。前端在 Modal 里让
/// 用户编辑/确认后，通过现有 `folderApi` + `noteApi` 写入。
///
/// 非流式：典型耗时 5~20 秒（比 plan_today 更长，因为正文更长）。
#[tauri::command]
pub async fn ai_draft_note(
    state: State<'_, AppState>,
    request: DraftNoteRequest,
) -> Result<DraftNoteResponse, String> {
    let db = &state.db;
    AiService::draft_note(db, request)
        .await
        .map_err(|e| e.to_string())
}

/// 获取或创建笔记的"伴生 AI 对话"
///
/// 编辑器右侧抽屉用：每篇笔记有一条专属对话，懒创建（首次开抽屉才建）。
/// 如果对话还在 → 直接返回；如果对话被删了 / 没建过 → 新建并挂载本笔记。
///
/// 流程：
///   1. 读 notes.companion_conversation_id
///   2. 若有 → 验证对话还存在；存在直接返回，不存在置 None 走步骤 3
///   3. 没有 → 用默认模型建对话 + setAttachedNotes([note_id]) + 写回 notes 表
#[tauri::command]
pub fn get_or_create_companion_conversation(
    state: State<'_, AppState>,
    note_id: i64,
) -> Result<AiConversation, String> {
    let db = &state.db;

    // 1) 看现有的还在不在
    let existing = db
        .get_note_companion_conversation(note_id)
        .map_err(|e| e.to_string())?;
    if let Some(conv_id) = existing {
        if let Ok(conv) = db.get_ai_conversation(conv_id) {
            return Ok(conv);
        }
        // 对话被删了：解除关联，下面重建
        let _ = db.set_note_companion_conversation(note_id, None);
    }

    // 2) 没有就建一条新对话，标题取笔记当前标题
    let note = db
        .get_note(note_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("笔记 {} 不存在", note_id))?;
    let title = if note.title.trim().is_empty() {
        format!("笔记 #{}", note_id)
    } else {
        note.title.chars().take(40).collect::<String>()
    };
    let default_model = db.get_default_ai_model().map_err(|e| e.to_string())?;
    let conv = db
        .create_ai_conversation(&title, default_model.id, None)
        .map_err(|e| e.to_string())?;
    // 自动把本笔记挂上去作为附加上下文
    db.set_conversation_attached_notes(conv.id, &[note_id])
        .map_err(|e| e.to_string())?;
    // 关联回笔记
    db.set_note_companion_conversation(note_id, Some(conv.id))
        .map_err(|e| e.to_string())?;

    // 重新拉一次拿带 attached_note_ids 的最新版本
    db.get_ai_conversation(conv.id).map_err(|e| e.to_string())
}

/// 分叉 / 克隆会话：`up_to_message_id` 给了就从那条回答处分叉，不给就整个克隆。
/// 返回新会话（前端切过去）
#[tauri::command(async)]
pub fn fork_ai_conversation(
    state: State<'_, AppState>,
    conversation_id: i64,
    up_to_message_id: Option<i64>,
) -> Result<AiConversation, String> {
    crate::services::ai_conversation::ConversationService::fork(&state.db, conversation_id, up_to_message_id)
        .map_err(|e| e.to_string())
}

/// 置顶 / 取消置顶会话
#[tauri::command(async)]
pub fn set_ai_conversation_pinned(
    state: State<'_, AppState>,
    conversation_id: i64,
    pinned: bool,
) -> Result<(), String> {
    crate::services::ai_conversation::ConversationService::set_pinned(&state.db, conversation_id, pinned)
        .map_err(|e| e.to_string())
}

/// 整个会话导出成 Markdown 文本（「复制为 Markdown」），格式与「存为笔记」一致
#[tauri::command(async)]
pub fn get_ai_conversation_markdown(
    state: State<'_, AppState>,
    conversation_id: i64,
) -> Result<String, String> {
    crate::services::ai_conversation::ConversationService::markdown(&state.db, conversation_id)
        .map_err(|e| e.to_string())
}

/// B 方向：把整个 AI 对话归档为一篇笔记
///
/// 对话内所有消息按用户/AI 顺序拼成 markdown，落库到 `notes` 表，
/// `from_ai_conversation_id` 字段记下来源以便日后双向追溯。
/// 标题：用户传 None 时取对话当前 title（"新对话"或自动总结的首问标题）。
#[tauri::command]
pub fn archive_ai_conversation_to_note(
    state: State<'_, AppState>,
    conversation_id: i64,
    title: Option<String>,
    folder_id: Option<i64>,
) -> Result<Note, String> {
    let db = &state.db;
    let conv = db
        .get_ai_conversation(conversation_id)
        .map_err(|e| e.to_string())?;
    let messages = db
        .list_ai_messages(conversation_id)
        .map_err(|e| e.to_string())?;

    if messages.is_empty() {
        return Err("对话还没有任何消息，无法归档".to_string());
    }

    // 拼 markdown：> 元信息行 + 每轮 Q/A 块（与「复制为 Markdown」共用同一份拼法）
    let mut md = String::new();
    md.push_str(&format!(
        "> 由 AI 对话归档于 {}\n\n",
        chrono::Local::now().format("%Y-%m-%d %H:%M")
    ));
    md.push_str(&crate::services::ai_conversation::messages_markdown(&messages));

    let final_title = title
        .map(|t| t.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(conv.title);

    // 直接把拼好的 markdown 作为笔记正文落库。
    // Tiptap 加载笔记时走 tiptap-markdown 的 setContent（markdown-it 解析），
    // 传裸 markdown 才会渲染成标题/表格/分割线等。
    // 【历史坑】旧实现把 md 包成 `<p>…<br/>…</p>` 再存：markdown-it（html:true）会把
    // 以 <p> 开头的内容当作原始 HTML 块整段透传，导致里面的 `##`/`|`/`---` 全部
    // 以源码字面显示（编辑器里看到一片 markdown 源码）。去掉 HTML 包裹即修复。
    let note = db
        .create_note(&NoteInput {
            title: final_title,
            content: md,
            folder_id,
        })
        .map_err(|e| e.to_string())?;
    db.set_note_from_ai_conversation(note.id, Some(conversation_id))
        .map_err(|e| e.to_string())?;

    // 重新拉一次拿带 from_ai_conversation_id 的完整 Note
    db.get_note(note.id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "归档后查询笔记失败".to_string())
}

/// 前端回传 AI 导入请求（`ai:import-request`）的处理结果，唤醒挂起中的 `request_import` 工具调用。
/// 请求已超时 / 对话已停止时静默忽略。
#[tauri::command]
pub fn ai_resolve_import(
    request_id: String,
    outcome: crate::services::ai_import::ImportOutcome,
) -> Result<(), String> {
    crate::services::ai_import::resolve(&request_id, outcome).map_err(|e| e.to_string())
}
