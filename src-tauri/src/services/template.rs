use chrono::{Local, NaiveDate};

use crate::database::Database;
use crate::error::AppError;
use crate::models::{NoteTemplate, NoteTemplateInput};
use crate::services::note::NoteService;

/// 模板内容里的占位符渲染：把 `{{date}}` / `{{weekday}}` 等替换成本地时间。
///
/// 支持：date / time / datetime / year / month / day / weekday / title，
/// 以及自定义格式 `{{date:YYYY年M月D日 dddd}}`（记号表见 kb_core::template_vars）。
/// 实现放在 kb-core，MCP 那边按模板建笔记也走同一份。
///
/// `for_date` 用于"翻历史日记套模板"等需要锁定特定日期的场景：传 Some(YYYY-MM-DD)
/// 时，日期类变量都按该日期渲染；时分秒依然取当下时刻
/// （否则历史日记里时分都是 00:00 反而怪）。传 None 时全部走当下。
pub fn render_variables(content: &str, title: &str, for_date: Option<NaiveDate>) -> String {
    let now = Local::now();
    let date = for_date.unwrap_or_else(|| now.date_naive());
    kb_core::template_vars::render(content, title, date, now)
}

/// 模板服务
pub struct TemplateService;

impl TemplateService {
    /// 获取所有模板
    pub fn list(db: &Database) -> Result<Vec<NoteTemplate>, AppError> {
        db.list_templates()
    }

    /// 获取单个模板
    pub fn get(db: &Database, id: i64) -> Result<NoteTemplate, AppError> {
        db.get_template(id)
    }

    /// 创建模板
    pub fn create(db: &Database, input: &NoteTemplateInput) -> Result<NoteTemplate, AppError> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::InvalidInput("模板名称不能为空".into()));
        }
        db.create_template(input)
    }

    /// 更新模板
    pub fn update(
        db: &Database,
        id: i64,
        input: &NoteTemplateInput,
    ) -> Result<NoteTemplate, AppError> {
        let name = input.name.trim();
        if name.is_empty() {
            return Err(AppError::InvalidInput("模板名称不能为空".into()));
        }
        db.update_template(id, input)
    }

    /// 删除模板
    pub fn delete(db: &Database, id: i64) -> Result<(), AppError> {
        db.delete_template(id)
    }

    /// 把已有笔记另存为模板：正文原样拷过去（不渲染变量，笔记里手写的 `{{date}}` 会保留成占位符）。
    ///
    /// 加密笔记库里存的是密文，拷过去模板就是一堆乱码，而且会把加密内容变成明文模板，直接拒绝。
    pub fn create_from_note(
        db: &Database,
        note_id: i64,
        name: &str,
        description: &str,
    ) -> Result<NoteTemplate, AppError> {
        let note = NoteService::get(db, note_id)?;
        if note.is_encrypted {
            return Err(AppError::InvalidInput(
                "加密笔记不能另存为模板，请先取消加密".into(),
            ));
        }
        let input = NoteTemplateInput {
            name: name.trim().to_string(),
            description: description.trim().to_string(),
            content: note.content,
        };
        Self::create(db, &input)
    }
}
