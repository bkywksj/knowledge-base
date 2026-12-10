//! kb-mcp · Knowledge Base MCP Server + CLI (stdio binary)
//!
//! 两种用法：
//! 1. **MCP server**（默认，无子命令）：`kb-mcp [--db-path X] [--writable]`
//!    （不传 `--db-path` 时读主应用写的发现文件 `kb-mcp.json` 定库，见 kb_core::discovery）
//!    → 委托给 kb_core::KbServer 跑 stdio JSON-RPC，供 Claude Desktop / Cursor 等连。
//! 2. **CLI 查询**（#6，子命令）：`kb-mcp --db-path X search "关键词"` 等
//!    → 直接打印 JSON 到 stdout，省去走 MCP 协议的 token，命令行/脚本可直接用。
//!
//! 业务（KbDb / KbServer / 27 工具 / SQL）全部在 kb-core crate，
//! 主应用 (knowledge_base) 也通过同一份 kb-core 跑 in-memory MCP server。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use kb_core::{discovery, CliQuery, KbDb, KbServer};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, Content, ListToolsResult, PaginatedRequestParams, ServerInfo,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use serde_json::Value;

mod stdio_compat;
mod surface;
use surface::ToolSurface;

#[derive(Debug, Parser)]
#[command(
    name = "kb-mcp",
    version,
    about = "Knowledge Base MCP Server + CLI - 把本地知识库以 MCP 协议 / 命令行暴露给 LLM 客户端"
)]
struct Cli {
    /// 知识库 SQLite 文件路径。通常是主应用的 app.db。
    /// 例：Windows 下 C:\Users\<name>\AppData\Roaming\com.agilefr.kb\app.db
    /// 不传时读主应用写的发现文件 kb-mcp.json 取当前库路径（推荐：用户迁移数据目录后不用改客户端配置）。
    #[arg(long, env = "KB_MCP_DB_PATH")]
    db_path: Option<PathBuf>,

    /// 启用写工具（create_note / update_note / add_tag_to_note 等）。
    /// 默认关闭 = 完全只读，更安全；显式打开后 LLM 可创建/修改你的笔记。
    /// 仅对 MCP server 模式有意义；CLI 查询子命令一律只读。
    #[arg(long, default_value_t = false)]
    writable: bool,

    /// 子命令。缺省（不带任何子命令）= 以 stdio MCP server 运行（向后兼容旧客户端配置）。
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 以 stdio MCP server 运行（与不带子命令等价）
    Serve,
    /// 全文搜索笔记（FTS5 + LIKE），打印命中列表 JSON
    Search {
        /// 搜索关键词
        query: String,
        /// 返回上限，默认 20
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// 按 id 取单篇笔记全文，打印 JSON
    Get {
        /// 笔记 id
        id: i64,
    },
    /// 列出所有标签，打印 JSON
    Tags,
    /// 最近更新的笔记，打印 JSON
    Recent {
        /// 返回上限，默认 20
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    /// 按标签名筛选笔记，打印 JSON
    Tag {
        /// 标签名（精确匹配）
        tag: String,
        /// 返回上限，默认 30
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
}

/// 定库：显式 `--db-path` 优先；没给就读主应用写的发现文件。
/// 发现文件位置可用 `KB_MCP_DISCOVERY` 覆盖（测试 / 非标准安装用），否则按本构建的 dev/prod 取默认目录。
fn resolve_db_path(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        return Ok(p.to_path_buf());
    }
    let file = match std::env::var_os("KB_MCP_DISCOVERY") {
        Some(p) => PathBuf::from(p),
        None => discovery::default_app_data_dir(cfg!(debug_assertions))
            .context("定位不到知识库数据目录，请用 --db-path 指定数据库")?
            .join(discovery::DISCOVERY_FILE),
    };
    if !file.exists() {
        anyhow::bail!(
            "没传 --db-path，也找不到发现文件 {}。请先打开一次知识库（新版本启动时会写这个文件），\
             或用 --db-path 指定数据库",
            file.display()
        );
    }
    Ok(PathBuf::from(discovery::read(&file)?.db_path))
}

/// stdio 对外的 server：包一层 KbServer，只在混合工具面时改 tools/list、instructions 与三个元工具（见 surface.rs）。
/// 平铺模式下三个方法都原样转给 KbServer，行为与改动前一致。kb-core 不动：主应用也在用它。
#[derive(Clone)]
struct KbMcp {
    inner: KbServer,
    surface: ToolSurface,
    writable: bool,
}

impl ServerHandler for KbMcp {
    fn get_info(&self) -> ServerInfo {
        let mut info = self.inner.get_info();
        if self.surface == ToolSurface::Hybrid {
            info.instructions = Some(surface::hybrid_instructions(self.writable));
        }
        info
    }

    async fn list_tools(
        &self,
        request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let mut res = self.inner.list_tools(request, context).await?;
        if self.surface == ToolSurface::Hybrid {
            res.tools = surface::hybrid_tools(std::mem::take(&mut res.tools));
        }
        Ok(res)
    }

    async fn call_tool(
        &self,
        mut request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        if self.surface != ToolSurface::Hybrid || !surface::is_meta_tool(&request.name) {
            return self.inner.call_tool(request, context).await;
        }
        // 工具表取自 KbServer 本身：已按用户的白名单裁剪，裁掉的搜不到也调不到
        let all = self.inner.list_tools(None, context.clone()).await?.tools;
        let err = |msg: String| Ok(CallToolResult::error(vec![Content::text(msg)]));
        let args = request.arguments.take().unwrap_or_default();
        match request.name.as_ref() {
            surface::SEARCH_TOOL => {
                let query = args.get("query").and_then(Value::as_str).unwrap_or("");
                let limit = args.get("limit").and_then(Value::as_u64);
                Ok(CallToolResult::success(vec![Content::text(surface::search(&all, query, limit))]))
            }
            surface::DESCRIBE_TOOL => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or("");
                match surface::describe(&all, name) {
                    Some(def) => Ok(CallToolResult::success(vec![Content::text(
                        serde_json::to_string_pretty(&def).unwrap_or_default(),
                    )])),
                    None => err(format!("没有名为「{name}」的知识库能力，先用 {} 按关键词搜", surface::SEARCH_TOOL)),
                }
            }
            _ => match surface::parse_invoke(&args) {
                Ok((name, arguments)) => {
                    if !all.iter().any(|t| t.name == name) {
                        return err(format!("没有名为「{name}」的知识库能力，先用 {} 按关键词搜", surface::SEARCH_TOOL));
                    }
                    request.name = name.into();
                    request.arguments = Some(arguments);
                    self.inner.call_tool(request, context).await
                }
                Err(msg) => err(msg),
            },
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // clap 自己处理 --help / --version（写 stdout 后 exit），先解析再打日志
    let cli = Cli::parse();

    let db_path = resolve_db_path(cli.db_path.as_deref())?;
    if !db_path.exists() {
        anyhow::bail!("db 文件不存在: {}", db_path.display());
    }

    // ── CLI 查询模式（子命令，非 Serve）：只读查询 → 打印 JSON → 退出 ──
    if let Some(cmd) = cli.command.as_ref() {
        if !matches!(cmd, Command::Serve) {
            // CLI 一律只读打开（查询不改库）；直调工具方法不经 router，不受白名单影响
            let db = KbDb::open(&db_path, /* writable */ false)?;
            let server = KbServer::new(db, /* writable */ false);
            let query = match cmd {
                Command::Search { query, limit } => CliQuery::Search {
                    query: query.clone(),
                    limit: *limit,
                },
                Command::Get { id } => CliQuery::Get { id: *id },
                Command::Tags => CliQuery::Tags,
                Command::Recent { limit } => CliQuery::Recent { limit: *limit },
                Command::Tag { tag, limit } => CliQuery::SearchByTag {
                    tag: tag.clone(),
                    limit: *limit,
                },
                Command::Serve => unreachable!("Serve 已在外层排除"),
            };
            match server.cli_run(&query) {
                Ok(json) => {
                    println!("{json}");
                    return Ok(());
                }
                Err(e) => {
                    eprintln!("[kb-mcp] 查询失败: {e}");
                    std::process::exit(1);
                }
            }
        }
    }

    // ── MCP server 模式（默认 / Serve 子命令）──
    // 写权限 = 客户端配置带 --writable 且用户没在知识库设置里关掉「允许外部 AI 修改」。
    // 先只读打开查一次总闸：关了就全程只读打开，内核层面拦住写入，而不只是工具层拒绝。
    let writable = cli.writable && {
        let probe = KbDb::open(&db_path, false)?;
        let allowed = probe.read_config(discovery::EXTERNAL_WRITABLE_KEY).as_deref() != Some("0");
        if !allowed {
            eprintln!("[kb-mcp] 知识库设置里关闭了外部 AI 写权限，忽略 --writable，按只读运行");
        }
        allowed
    };

    let tool_surface = ToolSurface::from_env();

    // 关键：日志走 stderr，stdout 是 JSON-RPC 通道，绝对不能污染
    eprintln!(
        "[kb-mcp] starting v{}, db = {}, mode = {}, surface = {}",
        env!("CARGO_PKG_VERSION"),
        db_path.display(),
        if writable { "READ-WRITE" } else { "READ-ONLY" },
        tool_surface.as_str()
    );

    let db = KbDb::open(&db_path, writable)?;
    // 工具白名单（#5）：从主应用 app_config 读「保留哪些工具」，裁剪掉其余的省 token。
    // 主应用设置页改白名单后，外部客户端重连本 sidecar 即生效（无需改 Claude Desktop 配置）。
    let keep = db.read_tool_whitelist();
    if let Some(ref k) = keep {
        eprintln!("[kb-mcp] tool whitelist active: keep {} tools (+ping)", k.len());
    }
    let server = KbMcp {
        inner: KbServer::new_filtered(db, writable, keep),
        surface: tool_surface,
        writable,
    };

    // 接管 stdin/stdout，按 JSON-RPC 帧收发。不直接用 rmcp 的 stdio()：反重力等新客户端握手前先发
    // server/discover，rmcp 1.x 会直接断开（见 stdio_compat）
    let service = server
        .serve(stdio_compat::stdio())
        .await
        .with_context(|| "rmcp serve(stdio) 启动失败")?;

    eprintln!("[kb-mcp] ready");
    service.waiting().await?;
    eprintln!("[kb-mcp] shutdown");
    Ok(())
}
