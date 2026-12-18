//! 笔记模板占位符渲染（主应用与 kb-mcp 共用这一份，别再各写一套）。
//!
//! 固定变量：`{{date}}` `{{time}}` `{{datetime}}` `{{year}}` `{{month}}` `{{day}}`
//! `{{weekday}}` `{{title}}`。
//!
//! 自定义格式：`{{date:格式}}`（`time:` / `datetime:` 前缀等价，只是写起来更直观），
//! 格式记号沿用 dayjs / Obsidian 的写法，用户从别的软件搬模板过来可以直接用：
//!
//! | 记号 | 含义 | 示例 |
//! |------|------|------|
//! | YYYY / YY | 年 | 2026 / 26 |
//! | MM / M | 月 | 03 / 3 |
//! | DD / D | 日 | 08 / 8 |
//! | HH / H | 时（24 小时） | 09 / 9 |
//! | mm / m | 分 | 05 / 5 |
//! | ss / s | 秒 | 07 / 7 |
//! | dddd / ddd | 星期 | 星期一 / 周一 |
//! | `[文字]` | 原样输出方括号里的文字 | `[第]` |
//!
//! 其余字符原样输出，例如 `{{date:YYYY年M月D日 dddd}}` → `2026年3月8日 星期日`。

use chrono::{DateTime, Datelike, Local, NaiveDate, Timelike};

/// 自定义格式最长多少字符。超过就不当作占位符（防止把跨段落 / 跨 HTML 标签的两段花括号误配到一起）。
const MAX_FORMAT_LEN: usize = 64;

const WEEKDAY_LONG: [&str; 7] = ["星期一", "星期二", "星期三", "星期四", "星期五", "星期六", "星期日"];
const WEEKDAY_SHORT: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];

/// 渲染模板内容里的全部占位符。
///
/// - `date`：日期类变量（date / year / month / day / weekday 以及自定义格式里的年月日星期）取这一天，
///   翻历史日记套模板时传那一天
/// - `now`：时分秒取这一刻（历史日记里时分写成 00:00 反而怪，所以时间始终取当下）
pub fn render(content: &str, title: &str, date: NaiveDate, now: DateTime<Local>) -> String {
    let with_custom = render_custom_formats(content, date, now);
    let weekday = WEEKDAY_LONG[date.weekday().num_days_from_monday() as usize];
    let date_str = date.format("%Y-%m-%d").to_string();
    let time_str = now.format("%H:%M").to_string();
    // 带冒号的自定义格式已在上一步处理完；下面这些 token 彼此不是子串关系（{{datetime}} 不含 {{date}}），顺序安全
    with_custom
        .replace("{{datetime}}", &format!("{} {}", date_str, time_str))
        .replace("{{date}}", &date_str)
        .replace("{{time}}", &time_str)
        .replace("{{year}}", &date.format("%Y").to_string())
        .replace("{{month}}", &date.format("%m").to_string())
        .replace("{{day}}", &date.format("%d").to_string())
        .replace("{{weekday}}", weekday)
        .replace("{{title}}", title)
}

/// 便捷版：日期和时间都取当下。
pub fn render_now(content: &str, title: &str) -> String {
    let now = Local::now();
    render(content, title, now.date_naive(), now)
}

/// 处理 `{{date:格式}}` / `{{time:格式}}` / `{{datetime:格式}}`，其它 `{{...}}` 原样保留。
fn render_custom_formats(content: &str, date: NaiveDate, now: DateTime<Local>) -> String {
    let mut out = String::with_capacity(content.len());
    let mut rest = content;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        let parsed = after_open.find("}}").and_then(|end| {
            let inner = after_open[..end].trim();
            let (_, fmt) = ["datetime:", "date:", "time:"]
                .iter()
                .find_map(|p| inner.strip_prefix(p).map(|f| (*p, f)))?;
            // 格式里出现 < 或换行，说明这对花括号跨了 HTML 标签 / 段落，不是用户写的一个占位符
            if fmt.is_empty() || fmt.len() > MAX_FORMAT_LEN || fmt.contains(['<', '\n']) {
                return None;
            }
            Some((end, format_datetime(fmt, date, now)))
        });
        match parsed {
            Some((end, rendered)) => {
                out.push_str(&rendered);
                rest = &after_open[end + 2..];
            }
            None => {
                out.push_str("{{");
                rest = after_open;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 按 dayjs 风格的格式串输出日期时间。记号从长到短匹配，未识别的字符原样输出。
pub fn format_datetime(fmt: &str, date: NaiveDate, now: DateTime<Local>) -> String {
    let mut out = String::new();
    let mut rest = fmt;
    while let Some(c) = rest.chars().next() {
        // [文字] 原样输出；没有配对的 ] 就把 [ 当普通字符
        if c == '[' {
            if let Some(close) = rest.find(']') {
                out.push_str(&rest[1..close]);
                rest = &rest[close + 1..];
                continue;
            }
        }
        let wd = date.weekday().num_days_from_monday() as usize;
        let token: Option<(usize, String)> = if rest.starts_with("YYYY") {
            Some((4, format!("{:04}", date.year())))
        } else if rest.starts_with("YY") {
            Some((2, format!("{:02}", date.year().rem_euclid(100))))
        } else if rest.starts_with("MM") {
            Some((2, format!("{:02}", date.month())))
        } else if rest.starts_with('M') {
            Some((1, date.month().to_string()))
        } else if rest.starts_with("DD") {
            Some((2, format!("{:02}", date.day())))
        } else if rest.starts_with('D') {
            Some((1, date.day().to_string()))
        } else if rest.starts_with("dddd") {
            Some((4, WEEKDAY_LONG[wd].to_string()))
        } else if rest.starts_with("ddd") {
            Some((3, WEEKDAY_SHORT[wd].to_string()))
        } else if rest.starts_with("HH") {
            Some((2, format!("{:02}", now.hour())))
        } else if rest.starts_with('H') {
            Some((1, now.hour().to_string()))
        } else if rest.starts_with("mm") {
            Some((2, format!("{:02}", now.minute())))
        } else if rest.starts_with('m') {
            Some((1, now.minute().to_string()))
        } else if rest.starts_with("ss") {
            Some((2, format!("{:02}", now.second())))
        } else if rest.starts_with('s') {
            Some((1, now.second().to_string()))
        } else {
            None
        };
        match token {
            Some((len, s)) => {
                out.push_str(&s);
                rest = &rest[len..];
            }
            None => {
                out.push(c);
                rest = &rest[c.len_utf8()..];
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn fixed() -> (NaiveDate, DateTime<Local>) {
        let date = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap(); // 星期日
        let now = Local.with_ymd_and_hms(2026, 3, 8, 9, 5, 7).unwrap();
        (date, now)
    }

    #[test]
    fn fixed_variables_unchanged() {
        let (d, n) = fixed();
        assert_eq!(
            render("{{date}} {{time}} {{datetime}} {{weekday}} {{title}}", "周报", d, n),
            "2026-03-08 09:05 2026-03-08 09:05 星期日 周报"
        );
    }

    #[test]
    fn custom_formats() {
        let (d, n) = fixed();
        assert_eq!(render("{{date:YYYY/MM/DD}}", "", d, n), "2026/03/08");
        assert_eq!(render("{{date:YYYY年M月D日 dddd}}", "", d, n), "2026年3月8日 星期日");
        assert_eq!(render("{{date:YY.MM.DD ddd}}", "", d, n), "26.03.08 周日");
        assert_eq!(render("{{time:HH:mm:ss}}", "", d, n), "09:05:07");
        assert_eq!(render("{{datetime:YYYY-MM-DD HH:mm}}", "", d, n), "2026-03-08 09:05");
        assert_eq!(render("{{ date:[第]D[天] }}", "", d, n), "第8天");
    }

    #[test]
    fn leaves_unknown_and_broken_braces() {
        let (d, n) = fixed();
        assert_eq!(render("{{foo}} {{date:}}", "", d, n), "{{foo}} {{date:}}");
        assert_eq!(render("{{date:YYYY</p><p>}}", "", d, n), "{{date:YYYY</p><p>}}");
        assert_eq!(render("{{ 未闭合", "", d, n), "{{ 未闭合");
        assert_eq!(render("<p>{{date:MM-DD}}</p>", "", d, n), "<p>03-08</p>");
    }
}
