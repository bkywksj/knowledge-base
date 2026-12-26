//! MCP 工具面：平铺（flat，默认）与混合（hybrid，按客户端开启）
//!
//! ## 为什么要有混合模式
//!
//! 反重力（Antigravity / agy）把所有 MCP 服务器的工具**合计**限制在 100 个，超出的按服务器顺序截掉，
//! 模型调用时报 `tool xxx is not enabled`。知识库 30 个工具，和智码 / AgileShot / reeve / sigil 一起开时
//! 容易超。混合模式只列 10 个高频工具 + 三个元工具（`kb_search` 搜能力、`kb_describe` 看参数、
//! `kb_invoke` 调用），共 13 个。
//!
//! 与智码 / AgileShot / AgileCast / reeve / sigil 共用一套约定（统一工具面规范 v1，见 tauri 框架的
//! mcp-server 技能）：`KB_TOOL_SURFACE=hybrid` 环境变量、`<name>_search/describe/invoke` 三个元工具、
//! 每个 MCP ≤10 个直调工具。
//!
//! ## 刻意的设计约束（改之前先读）
//!
//! - **默认平铺，只能显式开启**：只认 `hybrid`，缺省 / 拼错一律平铺。谁写客户端配置谁决定
//!   （智码接入反重力时写 `KB_TOOL_SURFACE=hybrid`）；Claude Code / Codex 保持平铺。
//! - **混合模式只改 `tools/list` 与 instructions**：`tools/call` 仍接受任何真实工具名。
//! - **`kb_invoke` 只改写工具名**：改写后交给同一个 KbServer，写权限、白名单照旧。不允许套娃调元工具。
//! - **只在 kb-mcp sidecar 里做**：kb-core 的 KbServer 主应用也在用，不动它；sidecar 用一层包装接管。
//! - **白名单优先**：用户在知识库设置里裁掉的工具，混合模式下也搜不到、调不到（工具表取自 KbServer 本身）。
//! - 混合模式的 instructions 单独一份，**不点名任何没直接列出的工具**：
//!   反重力会把没列出的工具名当成「not enabled」，点名只会诱导模型去直调。

use std::sync::Arc;

use rmcp::model::{JsonObject, Tool, ToolAnnotations};
use serde_json::{json, Value};

/// stdio sidecar 读的环境变量
pub const SURFACE_ENV: &str = "KB_TOOL_SURFACE";

pub const SEARCH_TOOL: &str = "kb_search";
pub const DESCRIBE_TOOL: &str = "kb_describe";
pub const INVOKE_TOOL: &str = "kb_invoke";

/// 混合模式直接列出的工具（≤10 个）：查（搜索 / 取全文 / 最近 / 标签 / 文件夹 / 任务）+ 两个最常用的写。
/// 改名单时同步 `surface_tests`。
pub const HOT_TOOLS: &[&str] = &[
    "search_notes",
    "get_note",
    "list_recent_notes",
    "list_tags",
    "search_by_tag",
    "list_folders",
    "list_notes_by_folder",
    "list_tasks",
    "create_note",
    "update_note",
];

const SEARCH_DEFAULT_LIMIT: usize = 10;
const SEARCH_MAX_LIMIT: usize = 30;
/// 搜索结果里每条描述保留的字数（sigil 盲测：80 字常把关键约束截掉）
const SEARCH_DESC_CHARS: usize = 160;

/// 中文关键词 → 工具名 / 描述里常见的英文词。工具名全是英文，中文搜索纯子串匹配一个都中不了。
const SYNONYMS: &[(&str, &str)] = &[
    ("笔记", "note notes"),
    ("文档", "note"),
    ("搜索", "search"),
    ("查找", "search"),
    ("全文", "get note"),
    ("最近", "recent"),
    ("标签", "tag tags"),
    ("双链", "backlinks"),
    ("反链", "backlinks"),
    ("引用", "backlinks"),
    ("任务", "task tasks"),
    ("待办", "task tasks"),
    ("子任务", "subtasks"),
    ("日记", "daily"),
    ("提示词", "prompt prompts"),
    ("文件夹", "folder folders"),
    ("目录", "folder folders"),
    ("模板", "template templates"),
    ("回收站", "trash"),
    ("恢复", "restore"),
    ("还原", "restore"),
    ("新建", "create"),
    ("创建", "create"),
    ("修改", "update"),
    ("编辑", "update"),
    ("更新", "update"),
    ("删除", "delete remove"),
    ("移动", "move"),
    ("批量", "batch"),
    ("改名", "rename"),
    ("重命名", "rename"),
    ("排序", "reorder"),
    ("添加", "add"),
    ("移除", "remove"),
];

/// 一个连接要的工具面
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolSurface {
    /// 全部工具逐个列出（默认，行为与改动前完全一致）
    #[default]
    Flat,
    /// 高频工具 + 三个元工具
    Hybrid,
}

impl ToolSurface {
    /// 只认显式的 `hybrid`；缺省、拼错、其他值一律平铺 —— 宁可多花 token，不可莫名其妙少了工具
    pub fn parse(v: Option<&str>) -> Self {
        match v {
            Some(v) if v.trim().eq_ignore_ascii_case("hybrid") => Self::Hybrid,
            _ => Self::Flat,
        }
    }

    pub fn from_env() -> Self {
        Self::parse(std::env::var(SURFACE_ENV).ok().as_deref())
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Hybrid => "hybrid",
        }
    }
}

/// 是否三个元工具之一
pub fn is_meta_tool(name: &str) -> bool {
    matches!(name, SEARCH_TOOL | DESCRIBE_TOOL | INVOKE_TOOL)
}

/// 混合模式的 instructions（≤2048 字符，只点名热工具与元工具）。writable 决定写工具那句怎么说。
/// 使用准则与平铺模式同一份（`kb_core::usage_rules`），这里只多一段元工具用法。
pub fn hybrid_instructions(writable: bool) -> String {
    format!(
        "{}\n\n{}\n\n{}",
        hybrid_head(),
        kb_core::usage_rules(),
        kb_core::write_status(writable)
    )
}

/// 混合模式说明的开头：元工具怎么用
fn hybrid_head() -> String {
    format!(
        "本 MCP server 暴露用户本地知识库（笔记 / 标签 / 双链 / 任务 / 日记 / Prompt / 文件夹），精简工具面。\n\
         直接列出的常用工具：search_notes / get_note / list_recent_notes / list_tags / search_by_tag / \
         list_folders / list_notes_by_folder / list_tasks / create_note / update_note。\n\
         其余能力（双链反查、日记、子任务、Prompt、模板、回收站与恢复、标签增删、移动 / 删除笔记、\
         文件夹新建 / 改名 / 移动 / 排序、新建与修改任务等）没有逐个列出，但都能用：\n\
         1. 先 {SEARCH_TOOL}(query) 按关键词搜（中英文都行，如「双链」「回收站」「日记」），结果第 1 条附完整参数；\n\
         2. 其余条目用 {DESCRIBE_TOOL}(name) 看参数；\n\
         3. 用 {INVOKE_TOOL}(name, arguments) 调用，与直接调用完全等价。\n\
         没搜过就不要回答「没有这个能力」。默认过滤回收站、隐藏、加密笔记，保护隐私。"
    )
}

fn schema(v: Value) -> Arc<JsonObject> {
    match v {
        Value::Object(m) => Arc::new(m),
        _ => Arc::new(JsonObject::new()),
    }
}

/// 三个元工具的定义。`hidden` = 没直接列出、要靠搜索找到的工具数（写进描述，让模型知道还有多少）
pub fn meta_tool_defs(hidden: usize) -> Vec<Tool> {
    let mut search = Tool::new(
        SEARCH_TOOL,
        format!(
            "【精简模式】此连接只直接列出常用工具，另有 {hidden} 个知识库能力未列出（双链反查、日记、子任务、Prompt、\
             模板、回收站与恢复、标签增删、移动 / 删除笔记、文件夹管理、任务新建与修改等）。需要时先用本工具按关键词搜\
             （中英文都行），结果第 1 条附完整参数，对上了就直接用 {INVOKE_TOOL} 调用，其余条目先用 {DESCRIBE_TOOL} 看参数。\
             没搜过别回答「没有这个能力」。query 为空时列出全部能力名。"
        ),
        schema(json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "关键词，空格分隔，如「双链」「回收站」「日记」" },
                "limit": { "type": "integer", "minimum": 1, "maximum": SEARCH_MAX_LIMIT, "description": "最多返回几条，默认 10" }
            }
        })),
    );
    search.annotations = Some(ToolAnnotations::new().read_only(true).destructive(false).idempotent(true));

    let mut describe = Tool::new(
        DESCRIBE_TOOL,
        format!("取一个知识库能力的完整定义（描述、inputSchema），调用 {INVOKE_TOOL} 前先看这里的参数。"),
        schema(json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": format!("能力名（来自 {SEARCH_TOOL} 的结果）") }
            },
            "required": ["name"]
        })),
    );
    describe.annotations = Some(ToolAnnotations::new().read_only(true).destructive(false).idempotent(true));

    let mut invoke = Tool::new(
        INVOKE_TOOL,
        format!(
            "调用一个知识库能力，与直接调用完全等价：同样受写权限开关与工具白名单约束。\
             是否只读 / 会改动以目标能力为准（见 {SEARCH_TOOL} / {DESCRIBE_TOOL} 结果）。"
        ),
        schema(json!({
            "type": "object",
            "properties": {
                "name": { "type": "string", "description": "能力名" },
                "arguments": { "type": "object", "description": format!("该能力的入参，按 {DESCRIBE_TOOL} 给出的 inputSchema 填") }
            },
            "required": ["name"]
        })),
    );
    // 不固定标 destructive：按注解决定审批的客户端会把只读查询也当破坏性拦（sigil 2026-12-08 盲测）
    invoke.annotations = Some(ToolAnnotations::new().read_only(false).destructive(false).open_world(false));

    vec![search, describe, invoke]
}

/// 混合模式的 tools/list：`all`（KbServer 的工具表，已按白名单裁剪）里的热工具 + 三个元工具
pub fn hybrid_tools(all: Vec<Tool>) -> Vec<Tool> {
    let total = all.len();
    let mut out: Vec<Tool> = all
        .into_iter()
        .filter(|t| HOT_TOOLS.contains(&t.name.as_ref()))
        .collect();
    let hidden = total.saturating_sub(out.len());
    out.extend(meta_tool_defs(hidden));
    out
}

/// 解析 kb_invoke 的入参 → (真实工具名, 真实入参)
///
/// 入参容错：`arguments` 正常是对象；有的模型会把它序列化成 JSON 字符串，也接受；
/// 另外接受未写进 schema 的 `arguments_json`（字符串），给不支持无属性 object 的客户端兜底。
pub fn parse_invoke(args: &JsonObject) -> Result<(String, JsonObject), String> {
    let name = args
        .get("name")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{INVOKE_TOOL} 缺少 name（要调用的能力名），可先用 {SEARCH_TOOL} 查"))?;
    if is_meta_tool(name) {
        return Err(format!("{INVOKE_TOOL} 不能调用元工具 {name}，请直接调用它"));
    }
    let from_str = |s: &str| -> Result<JsonObject, String> {
        if s.trim().is_empty() {
            return Ok(JsonObject::new());
        }
        match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(m)) => Ok(m),
            _ => Err(format!("{INVOKE_TOOL} 的 arguments 必须是对象（或对象的 JSON 字符串）")),
        }
    };
    let arguments = match args.get("arguments") {
        Some(Value::Object(m)) => m.clone(),
        Some(Value::String(s)) => from_str(s)?,
        None | Some(Value::Null) => match args.get("arguments_json") {
            Some(Value::String(s)) => from_str(s)?,
            None | Some(Value::Null) => JsonObject::new(),
            Some(_) => return Err(format!("{INVOKE_TOOL} 的 arguments_json 必须是 JSON 字符串")),
        },
        Some(_) => return Err(format!("{INVOKE_TOOL} 的 arguments 必须是对象")),
    };
    Ok((name.to_string(), arguments))
}

fn desc_of(t: &Tool) -> &str {
    t.description.as_deref().unwrap_or("")
}

fn short_desc(t: &Tool, max_chars: usize) -> String {
    let d = desc_of(t);
    let mut s: String = d.chars().take(max_chars).collect();
    if d.chars().count() > max_chars {
        s.push('…');
    }
    s
}

/// 工具分组 = 名字第一个下划线前的前缀（list / create / search …），只作轻微加权
fn group_of(name: &str) -> &str {
    name.split('_').next().unwrap_or(name)
}

/// 把查询拆成检索词：空白 / 下划线切分的原词 + 命中同义词表的英文词
fn search_terms(query: &str) -> Vec<String> {
    let q = query.trim().to_lowercase();
    let mut terms: Vec<String> = q
        .split(|c: char| c.is_whitespace() || c == '_' || c == ',' || c == '，' || c == '、')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for (zh, en) in SYNONYMS {
        if q.contains(zh) {
            terms.extend(en.split_whitespace().map(str::to_string));
        }
    }
    terms.sort();
    terms.dedup();
    terms
}

/// 检索词是否命中 text：英文词按整词比（按非字母数字切开后相等，或加 s 的复数，或 4 字以上的词头），
/// 免得「日志」→ log 命中 dialog / login；中文等非 ASCII 词、带符号的词仍按子串。
fn term_hits(text: &str, term: &str) -> bool {
    if term.is_empty() || !term.chars().all(|c| c.is_ascii_alphanumeric()) {
        return !term.is_empty() && text.contains(term);
    }
    text.split(|c: char| !c.is_ascii_alphanumeric()).any(|w| {
        w == term
            || (w.len() > term.len()
                && w.starts_with(term)
                && (term.len() >= 4 || &w[term.len()..] == "s"))
    })
}

/// kb_search：在 `visible` 里按关键词打分排序。返回人读文本（第 1 条附完整 inputSchema）
pub fn search(visible: &[Tool], query: &str, limit: Option<u64>) -> String {
    let limit = limit
        .map(|n| (n as usize).clamp(1, SEARCH_MAX_LIMIT))
        .unwrap_or(SEARCH_DEFAULT_LIMIT);

    if query.trim().is_empty() {
        let mut names: Vec<&str> = visible.iter().map(|t| t.name.as_ref()).collect();
        names.sort_unstable();
        return format!("共 {} 个能力：{}", names.len(), names.join(", "));
    }

    let terms = search_terms(query);
    let q_exact = query.trim().to_lowercase();
    let mut scored: Vec<(u32, &Tool)> = visible
        .iter()
        .map(|t| {
            let name = t.name.to_lowercase();
            let desc = desc_of(t).to_lowercase();
            let group = group_of(&name).to_string();
            let mut score = if name == q_exact { 100 } else { 0 };
            for term in &terms {
                if term_hits(&name, term) {
                    score += 3;
                }
                if term_hits(&desc, term) {
                    score += 1;
                }
                if group == *term {
                    score += 1;
                }
            }
            (score, t)
        })
        .filter(|(s, _)| *s > 0)
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
    let total_hits = scored.len();
    scored.truncate(limit);

    if scored.is_empty() {
        return format!(
            "没有匹配「{}」的能力。换个关键词（英文工具名里的词更容易中，如 note / tag / folder / task），\
             或 query 留空列出全部能力名。",
            query.trim()
        );
    }

    let mut lines = vec![format!(
        "匹配 {} 个，显示前 {} 个（用 {DESCRIBE_TOOL} 看参数，{INVOKE_TOOL} 调用）：",
        total_hits,
        scored.len()
    )];
    for (_, t) in &scored {
        lines.push(format!("- {} {}", t.name, short_desc(t, SEARCH_DESC_CHARS)));
    }
    // 第 1 条直接附完整参数：多数搜索第 1 条就是要的，省掉一次 describe
    let first = scored[0].1;
    let schema = serde_json::to_string(&*first.input_schema).unwrap_or_default();
    lines.push(format!("\n第 1 条 {} 的完整参数（inputSchema）：{}", first.name, schema));
    lines.join("\n")
}

/// kb_describe：返回单个工具的完整定义（与平铺模式 tools/list 里那一项相同）
pub fn describe(visible: &[Tool], name: &str) -> Option<Value> {
    visible
        .iter()
        .find(|t| t.name == name.trim())
        .and_then(|t| serde_json::to_value(t).ok())
}

#[cfg(test)]
mod surface_tests {
    use super::*;

    fn tool(name: &str, desc: &str) -> Tool {
        Tool::new(name.to_string(), desc.to_string(), schema(json!({"type": "object"})))
    }

    fn obj(v: Value) -> JsonObject {
        v.as_object().unwrap().clone()
    }

    /// 与 KbServer 真实工具表对齐（kb-core 的 27 工具 + ping 等），热工具必须都在里面
    fn real_tools() -> Vec<Tool> {
        kb_core::KbServer::all_tools_catalog()
            .into_iter()
            .map(|(n, d)| tool(&n, &d))
            .collect()
    }

    #[test]
    fn parse_only_accepts_explicit_hybrid() {
        assert_eq!(ToolSurface::parse(Some("hybrid")), ToolSurface::Hybrid);
        assert_eq!(ToolSurface::parse(Some(" HYBRID ")), ToolSurface::Hybrid);
        assert_eq!(ToolSurface::parse(Some("compact")), ToolSurface::Flat);
        assert_eq!(ToolSurface::parse(None), ToolSurface::Flat);
    }

    #[test]
    fn hot_tools_exist_and_fit_budget() {
        assert!(HOT_TOOLS.len() <= 10);
        let all = real_tools();
        for n in HOT_TOOLS {
            assert!(all.iter().any(|t| t.name == *n), "热工具 {n} 不在 KbServer 工具表里");
        }
        let shown = hybrid_tools(all.clone());
        assert_eq!(shown.len(), HOT_TOOLS.len() + 3);
        let search_desc = shown[HOT_TOOLS.len()].description.clone().unwrap_or_default();
        assert!(search_desc.contains(&format!("另有 {} 个", all.len() - HOT_TOOLS.len())));
    }

    #[test]
    fn invoke_parsing() {
        let (n, a) = parse_invoke(&obj(json!({"name": "get_backlinks", "arguments": {"id": 3}}))).unwrap();
        assert_eq!(n, "get_backlinks");
        assert_eq!(a["id"], 3);
        let (_, a) = parse_invoke(&obj(json!({"name": "x", "arguments": "{\"k\":1}"}))).unwrap();
        assert_eq!(a["k"], 1);
        let (_, a) = parse_invoke(&obj(json!({"name": "x", "arguments_json": "{\"k\":2}"}))).unwrap();
        assert_eq!(a["k"], 2);
        assert!(parse_invoke(&obj(json!({"arguments": {}}))).is_err());
        assert!(parse_invoke(&obj(json!({"name": SEARCH_TOOL}))).is_err());
        assert!(parse_invoke(&obj(json!({"name": "x", "arguments": [1]}))).is_err());
    }

    #[test]
    fn chinese_query_hits_real_tools() {
        let all = real_tools();
        let text = search(&all, "双链", None);
        assert!(text.contains("- get_backlinks"), "{text}");
        assert!(search(&all, "回收站", None).contains("list_trash"));
        assert!(search(&all, "日记", None).contains("list_daily_notes"));
        assert!(search(&all, "", None).starts_with(&format!("共 {} 个能力", all.len())));
        assert!(search(&all, "完全不相干的词zzz", None).contains("没有匹配"));
    }

    #[test]
    fn english_terms_match_whole_words() {
        assert!(term_hits("list_tags", "tag"));
        assert!(term_hits("list_templates", "template"));
        assert!(!term_hits("catalog_list", "log"));
        assert!(term_hits("看笔记", "笔记"));
    }

    #[test]
    fn describe_finds_only_visible() {
        let all = real_tools();
        assert!(describe(&all, "get_note").is_some());
        assert!(describe(&all, SEARCH_TOOL).is_none());
    }

    #[test]
    fn hybrid_instructions_constraints() {
        for w in [true, false] {
            let ins = hybrid_instructions(w);
            // Claude Code 按 UTF-16 码元截断；中文一字一码元，emoji 等会占两个
            assert!(ins.encode_utf16().count() <= 2048);
            assert!(ins.contains(kb_core::usage_rules()), "准则应与平铺模式同一份");
            assert!(ins.contains(SEARCH_TOOL) && ins.contains(INVOKE_TOOL));
            // 点名的工具只能是热工具或元工具（反重力把没列出的名字当 not enabled）
            for t in real_tools() {
                let n = t.name.as_ref();
                if !HOT_TOOLS.contains(&n) {
                    assert!(!ins.contains(n), "混合 instructions 不该点名 {n}");
                }
            }
        }
    }
}
