//! stdio 握手兼容层：让 rmcp 1.x 能被 MCP 2026-07-28 的新客户端（反重力 agy 等）拉起。
//!
//! 新客户端握手前会先发一条 `server/discover` 请求，拿不到结果再回退到 `initialize`。
//! rmcp 1.x 要求第一条消息必须是 `initialize`，收到别的直接断开（与 reeve 同款，见 reeve mcp/src/stdio_compat.rs）——
//! agy 里表现为 `server name knowledge_base failed to load: ... expect initialized request, but received: ... server/discover`。
//!
//! 这里在 stdin 前垫一层：`initialize` 之前收到的请求一律回 -32601（方法不存在），客户端据此回退到
//! `initialize`；之前的通知直接丢掉。见到 `initialize` 后原样透传，不再解析。
//! 此时 rmcp 还没往 stdout 写过任何东西，所以这里直接写 stdout 不会和它的输出交错。

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// `initialize` 之前收到的一行该怎么处理。
#[derive(Debug, PartialEq)]
pub enum PreInit {
    /// 交给 rmcp（`initialize` 本身，或认不出的内容 —— 让 rmcp 自己报错）
    Forward,
    /// 通知：丢掉
    Drop,
    /// 请求：直接回这一行（不交给 rmcp）
    Reply(String),
}

pub fn classify_pre_init(line: &str) -> PreInit {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
        return PreInit::Forward;
    };
    let Some(method) = v.get("method").and_then(|m| m.as_str()) else {
        return PreInit::Forward;
    };
    if method == "initialize" {
        return PreInit::Forward;
    }
    match v.get("id") {
        Some(id) if !id.is_null() => PreInit::Reply(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}（请先 initialize）"),
                },
            })
            .to_string(),
        ),
        _ => PreInit::Drop,
    }
}

/// 替代 `rmcp::transport::io::stdio()`：读端经过上面的过滤，写端仍是真实 stdout。
pub fn stdio() -> (tokio::io::DuplexStream, tokio::io::Stdout) {
    let (mut to_rmcp, rmcp_side) = tokio::io::duplex(1 << 20);
    tokio::spawn(async move {
        let mut reader = BufReader::new(tokio::io::stdin());
        let mut initialized = false;
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line).await {
                Ok(0) | Err(_) => break, // EOF：丢掉 to_rmcp，rmcp 随之结束
                Ok(_) => {}
            }
            if !initialized {
                match classify_pre_init(&line) {
                    PreInit::Drop => continue,
                    PreInit::Reply(reply) => {
                        let mut out = tokio::io::stdout();
                        let _ = out.write_all(format!("{reply}\n").as_bytes()).await;
                        let _ = out.flush().await;
                        continue;
                    }
                    PreInit::Forward => {
                        if line.contains("\"initialize\"") {
                            initialized = true;
                        }
                    }
                }
            }
            if to_rmcp.write_all(line.as_bytes()).await.is_err() {
                break;
            }
        }
    });
    (rmcp_side, tokio::io::stdout())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_before_initialize_gets_method_not_found() {
        let r = classify_pre_init(r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{}}"#);
        let PreInit::Reply(s) = r else { panic!("应直接回复: {r:?}") };
        let v: serde_json::Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["id"], 1);
        assert_eq!(v["error"]["code"], -32601);
    }

    #[test]
    fn initialize_and_garbage_are_forwarded() {
        assert_eq!(
            classify_pre_init(r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{}}"#),
            PreInit::Forward
        );
        assert_eq!(classify_pre_init("not json\n"), PreInit::Forward);
    }

    #[test]
    fn notifications_before_initialize_are_dropped() {
        assert_eq!(
            classify_pre_init(r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#),
            PreInit::Drop
        );
    }

    #[test]
    fn string_ids_are_echoed() {
        let PreInit::Reply(s) =
            classify_pre_init(r#"{"jsonrpc":"2.0","id":"a1","method":"ping"}"#)
        else {
            panic!()
        };
        assert!(s.contains("\"id\":\"a1\""));
    }
}
