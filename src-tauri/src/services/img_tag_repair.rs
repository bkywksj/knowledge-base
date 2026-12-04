//! 被空行截断的 `<img>` 标签修复（前端 `src/lib/imgAltRepair.ts` 的 Rust 版，规则保持一致）。
//!
//! 背景：Word 会给图片自动生成替代文字，形如「文本\n\n描述已自动生成」—— 中间带空行。
//! v3.5.4 之前导入的 Word 笔记把它原样写进 `<img alt="...">`。正文按 Markdown 解析
//! （markdown-it html:true）时，HTML 遇到空行就被截断：
//! - 未保存过的原始形态 `<p><img alt="文本\n\n描述已自动生成" src="kb-asset://…" /></p>`
//!   解析出一个 **alt 吞掉了后半截、没有 src** 的 `<img>` —— 图片位置一片空白，
//!   点它出缩放工具条但「1:1 / 适应页宽」都没反应（手机端用户反馈）；
//! - 保存过的会被转义成 `&lt;img ... src="kb-asset://kb\_assets/..." /&gt;` 文字。
//!
//! 电脑端编辑器加载时会修（前端 repairBrokenImgTags），但只改内存、不写回库：
//! 同步出去的仍是坏标签，没带这段修复的旧版手机端就一直显示空白。
//! 这里在**推送前**把库里的坏标签修好写回（见 [`repair_all_notes`]），
//! 修好的正文同步到任何版本的客户端都能正常显示。

use std::sync::OnceLock;

use regex::Regex;

use crate::database::Database;
use crate::error::AppError;

fn re_office_auto_alt() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?i)(描述已自动生成|Description automatically generated)\s*$").unwrap())
}

/// 形态一：未保存过的原始 HTML，引号值里跨行
fn re_raw_img() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"<img\s([^>]*?\n[^>]*?)\s*/?>").unwrap())
}

/// 形态二：保存过、被转义的残片（懒惰匹配到第一个 `&gt;`，等价于前端的 `(?:[^&]|&(?!gt;))*?`）
fn re_escaped_img() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?s)\\?&lt;img\s(.*?)\s*/?&gt;").unwrap())
}

fn re_alt_with_newline() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"\balt="[^"]*\n"#).unwrap())
}

fn re_alt() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"\balt="([^"]*)""#).unwrap())
}

fn re_multiline_value() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"="([^"]*\n[^"]*)""#).unwrap())
}

fn re_md_escape() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"\\([\\`*_{}\[\]()#+\-.!~|])").unwrap())
}

fn re_kb_asset_src() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r#"\bsrc="kb-asset://"#).unwrap())
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// alt 压成一行；Office 自动生成的描述返回空串
pub fn clean_image_alt(alt: &str) -> String {
    let one_line = collapse_ws(alt);
    if re_office_auto_alt().is_match(&one_line) {
        String::new()
    } else {
        one_line
    }
}

/// 属性串里：alt 走清洗，其余含换行的引号值压成一行
fn clean_attrs(attrs: &str) -> String {
    let with_alt = re_alt().replace(attrs, |c: &regex::Captures| format!("alt=\"{}\"", clean_image_alt(&c[1])));
    re_multiline_value()
        .replace_all(&with_alt, |c: &regex::Captures| format!("=\"{}\"", collapse_ws(&c[1])))
        .into_owned()
}

/// 把被空行截断的 `<img>` 修回完整标签；没有可修的内容返回 None
pub fn repair_broken_img_tags(md: &str) -> Option<String> {
    if !md.contains("img") {
        return None;
    }
    let step1 = re_raw_img().replace_all(md, |c: &regex::Captures| {
        let attrs = &c[1];
        if re_alt_with_newline().is_match(attrs) {
            format!("<img {} />", clean_attrs(attrs))
        } else {
            c[0].to_string()
        }
    });
    let step2 = re_escaped_img().replace_all(&step1, |c: &regex::Captures| {
        let attrs = &c[1];
        if !attrs.contains('\n') {
            return c[0].to_string();
        }
        let plain = re_md_escape().replace_all(attrs, "$1");
        // 只认指向本地附件的，避免误改用户自己写的 HTML 示例文字
        if !re_kb_asset_src().is_match(&plain) {
            return c[0].to_string();
        }
        format!("<img {} />", clean_attrs(&plain))
    });
    if step2 == md {
        None
    } else {
        Some(step2.into_owned())
    }
}

/// 推送前调用：把库里所有未删除、未加密笔记中的坏 `<img>` 修好写回。
///
/// 写回走 `update_note_content`（同时刷新 content_hash 和 updated_at），
/// 修好的版本比别的设备上的坏版本新，推送后对端拉取即覆盖。返回修了几篇。
pub fn repair_all_notes(db: &Database) -> Result<usize, AppError> {
    let mut fixed = 0;
    for (id, content) in db.list_notes_with_img_markup()? {
        if let Some(repaired) = repair_broken_img_tags(&content) {
            db.update_note_content(id, &repaired)?;
            fixed += 1;
        }
    }
    Ok(fixed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_auto_alt_dropped() {
        assert_eq!(clean_image_alt("文本\n\n描述已自动生成"), "");
        assert_eq!(clean_image_alt("图形用户界面, 文本, 应用程序, 电子邮件\n\n描述已自动生成"), "");
        assert_eq!(clean_image_alt("A screenshot\n\nDescription automatically generated"), "");
        assert_eq!(clean_image_alt("流程图\n第二行"), "流程图 第二行");
    }

    #[test]
    fn raw_html_with_multiline_alt() {
        let md = "<p>前文</p><p><img alt=\"文本\n\n描述已自动生成\" src=\"kb-asset://kb_assets/images/71/word-1.png\" /></p>";
        assert_eq!(
            repair_broken_img_tags(md).unwrap(),
            "<p>前文</p><p><img alt=\"\" src=\"kb-asset://kb_assets/images/71/word-1.png\" /></p>"
        );
    }

    #[test]
    fn escaped_fragment_restored_and_unescaped() {
        let md = "前文\n\n&lt;img alt=\"文本\n\n描述已自动生成\" src=\"kb-asset://kb\\_assets/images/71/word-1795533811378-7.png\" /&gt;\n\n## 相关法律条例";
        assert_eq!(
            repair_broken_img_tags(md).unwrap(),
            "前文\n\n<img alt=\"\" src=\"kb-asset://kb_assets/images/71/word-1795533811378-7.png\" />\n\n## 相关法律条例"
        );
    }

    #[test]
    fn multiple_images_all_repaired() {
        let one = |n: u32| {
            format!("&lt;img alt=\"文本\n\n描述已自动生成\" src=\"kb-asset://kb\\_assets/images/71/word-{n}.png\" /&gt;")
        };
        let md = format!("{}\n\n{}", one(1), one(2));
        assert_eq!(
            repair_broken_img_tags(&md).unwrap(),
            "<img alt=\"\" src=\"kb-asset://kb_assets/images/71/word-1.png\" />\n\n<img alt=\"\" src=\"kb-asset://kb_assets/images/71/word-2.png\" />"
        );
    }

    #[test]
    fn untouched_samples() {
        for s in [
            "&lt;img alt=\"a\nb\" src=\"https://example.com/x.png\" /&gt;",
            "&lt;img src=\"kb-asset://kb_assets/images/1/a.png\" /&gt;",
            "<img alt=\"正常\" src=\"kb-asset://kb_assets/images/1/a.png\" />",
            "<img alt=\"x\"\n src=\"kb-asset://kb_assets/images/1/a.png\" />",
            "没有图片的正文",
        ] {
            assert!(repair_broken_img_tags(s).is_none(), "不该改动: {s}");
        }
    }

    #[test]
    fn repair_all_notes_writes_back_and_skips_clean() {
        let db = Database::init(":memory:").unwrap();
        let broken = db
            .create_note(&crate::models::NoteInput {
                title: "word".into(),
                content: "<p><img alt=\"文本\n\n描述已自动生成\" src=\"kb-asset://kb_assets/images/1/w.png\" /></p>".into(),
                folder_id: None,
            })
            .unwrap();
        let clean = db
            .create_note(&crate::models::NoteInput {
                title: "ok".into(),
                content: "<img alt=\"图\" src=\"kb-asset://kb_assets/images/2/a.png\" />".into(),
                folder_id: None,
            })
            .unwrap();
        assert_eq!(repair_all_notes(&db).unwrap(), 1);
        let after = db.get_note(broken.id).unwrap().unwrap().content;
        assert_eq!(after, "<p><img alt=\"\" src=\"kb-asset://kb_assets/images/1/w.png\" /></p>");
        assert_eq!(
            db.get_note(clean.id).unwrap().unwrap().content,
            "<img alt=\"图\" src=\"kb-asset://kb_assets/images/2/a.png\" />"
        );
        // 再跑一次没有可修的
        assert_eq!(repair_all_notes(&db).unwrap(), 0);
    }
}
