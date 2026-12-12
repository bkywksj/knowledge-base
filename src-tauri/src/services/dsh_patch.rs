//! DeepSeek Harness（`dsh`）一键接入：读写家目录级补丁文件 `~/.dsh/cordis.patch.yml`。
//!
//! dsh 启动时把这个文件（YAML 列表，每项一个 patch）叠加到所有 profile 上，所以写这一处就全局生效。
//! 本应用只认、只动自己那一段带标记的块，块外每一行（注释、`!!js` 标签、换行风格、BOM）原样保留：
//!
//! ```yaml
//! # >>> reeve (Reeve 一键接入写入，勿手改本段) >>>
//! - insert:
//!     - id: mcp-reeve
//!       name: '@deepseek-ai/dsh-mcp-client'
//!       config:
//!         serverName: 'reeve'
//!         transport: stdio
//!         command: 'C:\Reeve\reeve-mcp.exe'
//!         args: []
//!         env:
//!           REEVE_TOKEN: '...'
//! # <<< reeve <<<
//! ```
//!
//! 不引入 YAML 解析器：用户文件里可能有 dsh 专用标签，解析再序列化会改坏它。拒绝写入的情形：
//! 本条目的起止标记不成对；块外第一行内容不是列表项（不是以 `-` 开头）—— 那就不是 dsh 认的补丁列表。
//!
//! 纯文本函数，不碰文件系统；各应用自己负责读文件、备份、原子写。

use std::path::{Path, PathBuf};

/// dsh 自带的 MCP 客户端插件名。
pub const DSH_MCP_PLUGIN: &str = "@deepseek-ai/dsh-mcp-client";

/// `<home>/.dsh/cordis.patch.yml`。
pub fn config_path(home: &Path) -> PathBuf {
    home.join(".dsh").join("cordis.patch.yml")
}

/// `<home>/.dsh`（装过 / 跑过 dsh 就有）。
#[allow(dead_code)]
pub fn config_dir(home: &Path) -> PathBuf {
    home.join(".dsh")
}

fn begin_prefix(entry: &str) -> String {
    format!("# >>> {entry} ")
}

fn end_marker(entry: &str) -> String {
    format!("# <<< {entry} <<<")
}

/// YAML 单引号字符串：内部 `'` 写成 `''`，反斜杠等原样（单引号串里不转义）。
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// 生成本条目的块（不含换行符的行列表）。`app_label` 只出现在起始注释里。
pub fn block(entry: &str, app_label: &str, command: &str, env: &[(&str, &str)]) -> Vec<String> {
    block_with_args(entry, app_label, command, &[], env)
}

/// 同 [`block`]，但启动命令带参数（如主程序兼任 MCP：`app.exe mcp`）。参数写成单引号流式列表。
#[allow(dead_code)]
pub fn block_with_args(
    entry: &str,
    app_label: &str,
    command: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> Vec<String> {
    let args_yaml = format!(
        "[{}]",
        args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(", ")
    );
    let mut v = vec![
        format!("# >>> {entry} ({app_label} 一键接入写入，勿手改本段) >>>"),
        "- insert:".to_string(),
        format!("    - id: mcp-{entry}"),
        format!("      name: {}", quote(DSH_MCP_PLUGIN)),
        "      config:".to_string(),
        format!("        serverName: {}", quote(entry)),
        "        transport: stdio".to_string(),
        format!("        command: {}", quote(command)),
        format!("        args: {args_yaml}"),
    ];
    if !env.is_empty() {
        v.push("        env:".to_string());
        for (k, val) in env {
            v.push(format!("          {k}: {}", quote(val)));
        }
    }
    v.push(end_marker(entry));
    v
}

/// 手动接入用的完整片段（换行 `\n`，末尾带换行）。各应用按需使用。
#[allow(dead_code)]
pub fn snippet(entry: &str, app_label: &str, command: &str, env: &[(&str, &str)]) -> String {
    let mut s = block(entry, app_label, command, env).join("\n");
    s.push('\n');
    s
}

struct Parsed {
    bom: bool,
    eol: &'static str,
    lines: Vec<String>,
    /// 本条目块的 [起, 止] 行号（含两端）。
    ours: Option<(usize, usize)>,
    /// 块外唯一内容行是 `[]`（空列表写法）时它的行号 —— 插入时替换掉它。
    empty_flow: Option<usize>,
}

fn parse(text: &str, entry: &str) -> Result<Parsed, String> {
    let (bom, body) = match text.strip_prefix('\u{feff}') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let eol = if body.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = body
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_string())
        .collect();
    if body.ends_with('\n') || body.is_empty() {
        lines.pop();
    }

    let bp = begin_prefix(entry);
    let em = end_marker(entry);
    let begins: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            let l = lines[i].trim_end();
            l.starts_with(&bp) && l.ends_with(">>>")
        })
        .collect();
    let ends: Vec<usize> = (0..lines.len()).filter(|&i| lines[i].trim_end() == em).collect();
    let ours = match (begins.as_slice(), ends.as_slice()) {
        ([], []) => None,
        ([b], [e]) if b < e => Some((*b, *e)),
        _ => {
            return Err(format!(
                "DeepSeek Harness 配置里「{entry}」段的起止标记不成对，请先手动检查 ~/.dsh/cordis.patch.yml"
            ))
        }
    };

    let mut empty_flow = None;
    let mut content: Vec<usize> = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if let Some((b, e)) = ours {
            if i >= b && i <= e {
                continue;
            }
        }
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') || t == "---" {
            continue;
        }
        content.push(i);
    }
    if let Some(&first) = content.first() {
        let l = &lines[first];
        if content.len() == 1 && l.trim() == "[]" {
            empty_flow = Some(first);
        } else if !l.starts_with('-') {
            return Err(
                "~/.dsh/cordis.patch.yml 不是 YAML 列表（dsh 要求每项一个 patch），为免改坏没有写入，请手动处理".into(),
            );
        }
    }
    Ok(Parsed { bom, eol, lines, ours, empty_flow })
}

fn render(p: &Parsed, lines: &[String]) -> String {
    let mut s = String::new();
    if p.bom {
        s.push('\u{feff}');
    }
    for l in lines {
        s.push_str(l);
        s.push_str(p.eol);
    }
    s
}

/// 插入或原位替换本条目的块；返回新全文。
pub fn upsert(text: &str, entry: &str, block_lines: &[String]) -> Result<String, String> {
    let p = parse(text, entry)?;
    let mut out: Vec<String> = Vec::with_capacity(p.lines.len() + block_lines.len());
    match p.ours {
        Some((b, e)) => {
            out.extend_from_slice(&p.lines[..b]);
            out.extend_from_slice(block_lines);
            out.extend_from_slice(&p.lines[e + 1..]);
        }
        None => {
            for (i, l) in p.lines.iter().enumerate() {
                if Some(i) != p.empty_flow {
                    out.push(l.clone());
                }
            }
            out.extend_from_slice(block_lines);
        }
    }
    Ok(render(&p, &out))
}

/// 删掉本条目的块；没有该块返回 `Ok(None)`。返回 (新全文, 被删的块)。
/// 删完若已无任何列表项，写成 `[]`，免得留下 dsh 读成 null 的空文件。
pub fn remove(text: &str, entry: &str) -> Result<Option<(String, Vec<String>)>, String> {
    let p = parse(text, entry)?;
    let Some((b, e)) = p.ours else { return Ok(None) };
    let removed = p.lines[b..=e].to_vec();
    let mut out: Vec<String> = Vec::with_capacity(p.lines.len());
    out.extend_from_slice(&p.lines[..b]);
    out.extend_from_slice(&p.lines[e + 1..]);
    let has_content = out.iter().any(|l| {
        let t = l.trim();
        !(t.is_empty() || t.starts_with('#') || t == "---")
    });
    if !has_content {
        out.push("[]".to_string());
    }
    Ok(Some((render(&p, &out), removed)))
}

/// 文件里是否有本条目的块（标记不成对也算「有」，让用户看到状态去处理）。
pub fn has_entry(text: &str, entry: &str) -> bool {
    let bp = begin_prefix(entry);
    text.lines().any(|l| l.trim_start_matches('\u{feff}').starts_with(&bp))
}

/// 块里取 `env` 下某个键的值（单引号 / 双引号 / 裸值都认）。
pub fn env_value(block_lines: &[String], key: &str) -> Option<String> {
    let pre = format!("{key}:");
    block_lines.iter().find_map(|l| {
        let t = l.trim();
        let v = t.strip_prefix(&pre)?.trim();
        if v.len() >= 2 && v.starts_with('\'') && v.ends_with('\'') {
            Some(v[1..v.len() - 1].replace("''", "'"))
        } else if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
            Some(v[1..v.len() - 1].to_string())
        } else {
            Some(v.to_string())
        }
    })
}

/// 块里取 `command` 的值（检测「指向是否过期」用）。
pub fn command_value(block_lines: &[String]) -> Option<String> {
    env_value(block_lines, "command")
}

/// 读出全文里本条目的块（没有 / 标记不成对返回 None）。
pub fn our_block(text: &str, entry: &str) -> Option<Vec<String>> {
    let p = parse(text, entry).ok()?;
    let (b, e) = p.ours?;
    Some(p.lines[b..=e].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER: &str = "# my patches\n- set:\n    foo: !!js/function 'x => x'\n\n";

    fn blk(entry: &str, cmd: &str, tok: &str) -> Vec<String> {
        block(entry, "Test", cmd, &[("T_TOKEN", tok)])
    }

    #[test]
    fn insert_into_missing_file_then_remove() {
        let t = upsert("", "app", &blk("app", r"C:\A b\x.exe", "t1")).unwrap();
        assert!(t.starts_with("# >>> app (Test"));
        assert!(t.contains(r"command: 'C:\A b\x.exe'"));
        assert!(has_entry(&t, "app"));
        let (back, removed) = remove(&t, "app").unwrap().unwrap();
        assert_eq!(back, "[]\n");
        assert_eq!(env_value(&removed, "T_TOKEN").as_deref(), Some("t1"));
        // `[]` 再插入会被替换，不会留两种写法
        let again = upsert(&back, "app", &blk("app", "x", "t2")).unwrap();
        assert!(!again.lines().any(|l| l == "[]"));
    }

    #[test]
    fn round_trip_keeps_user_lines_and_crlf() {
        let user = USER.replace('\n', "\r\n");
        let t = upsert(&user, "app", &blk("app", "x", "t")).unwrap();
        assert!(t.starts_with(&user));
        assert!(!t.replace("\r\n", "").contains('\n'), "全部 CRLF");
        let (back, _) = remove(&t, "app").unwrap().unwrap();
        assert_eq!(back, user);
    }

    #[test]
    fn replace_in_place_and_entries_coexist() {
        let t = upsert(USER, "app", &blk("app", "old", "t")).unwrap();
        let t = upsert(&t, "app-dev", &blk("app-dev", "dev", "d")).unwrap();
        let t = upsert(&t, "app", &blk("app", "new 'q'", "t")).unwrap();
        assert!(t.contains("command: 'new ''q'''"));
        assert!(!t.contains("'old'"));
        assert!(t.find("# >>> app (").unwrap() < t.find("# >>> app-dev (").unwrap(), "原位替换");
        assert_eq!(command_value(&our_block(&t, "app").unwrap()).as_deref(), Some("new 'q'"));
        let (t, _) = remove(&t, "app").unwrap().unwrap();
        assert!(has_entry(&t, "app-dev") && !has_entry(&t, "app"));
    }

    #[test]
    fn refuses_unpaired_markers_and_non_list() {
        let bad = "# >>> app (x) >>>\n- insert: []\n";
        assert!(upsert(bad, "app", &blk("app", "x", "t")).is_err());
        assert!(remove(bad, "app").is_err());
        assert!(upsert("foo: bar\n", "app", &blk("app", "x", "t")).is_err());
    }

    #[test]
    fn keeps_bom() {
        let t = upsert("\u{feff}- set: {}\n", "app", &blk("app", "x", "t")).unwrap();
        assert!(t.starts_with("\u{feff}- set: {}\n# >>> app"));
        assert_eq!(remove(&t, "app").unwrap().unwrap().0, "\u{feff}- set: {}\n");
    }

    #[test]
    fn remove_missing_is_none() {
        assert!(remove(USER, "app").unwrap().is_none());
    }
}
