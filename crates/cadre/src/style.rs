//! 呈现模块：CLI 人类可读输出的唯一出口，按 docs/design/09-design-language.md。
//!
//! - 记号只有 `○ ● ✓ ✕ ! · →`，每个只有一个含义。
//! - 一个主色（靛，只给品牌字样和焦点 ID），三个语义色（绿 ✓、红 ✕、琥珀 !），次要信息用暗色。
//! - 遵守 `NO_COLOR`；输出不是终端时自动无色；`CLICOLOR_FORCE` 可强制上色（快照测试用）。
//! - 标题按终端宽度截断，以 `…` 结尾；ID 永不截断。

use std::io::IsTerminal;

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// 设计语言里的全部记号。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// `○` 待开始
    Open,
    /// `●` 进行中
    Active,
    /// `✓` 已验证、闸门通过
    Verified,
    /// `✕` 失败或被拒
    Failed,
    /// `!` 需要你
    Attention,
    /// `·` 次要信息分隔
    Sep,
    /// `→` 下一步
    Next,
}

impl Mark {
    pub fn symbol(self) -> &'static str {
        match self {
            Mark::Open => "○",
            Mark::Active => "●",
            Mark::Verified => "✓",
            Mark::Failed => "✕",
            Mark::Attention => "!",
            Mark::Sep => "·",
            Mark::Next => "→",
        }
    }
}

const INDIGO: &str = "38;5;61";
const GREEN: &str = "32";
const RED: &str = "31";
const AMBER: &str = "33";
const DIM: &str = "2";

/// 没有终端宽度可用时的默认宽度；也是上限，免得宽屏上右栏离得太远。
const DEFAULT_WIDTH: usize = 80;
const MAX_WIDTH: usize = 100;

/// 一个输出流的呈现参数：是否上色、可用宽度。
#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub color: bool,
    pub width: usize,
}

enum Stream {
    Out,
    Err,
}

impl Style {
    /// 给标准输出用。
    pub fn stdout() -> Self {
        Self::detect(Stream::Out)
    }

    /// 给标准错误用。
    pub fn stderr() -> Self {
        Self::detect(Stream::Err)
    }

    /// 无色、固定宽度（单元测试用）。
    #[cfg(test)]
    pub fn plain(width: usize) -> Self {
        Self {
            color: false,
            width,
        }
    }

    fn detect(stream: Stream) -> Self {
        let is_tty = match stream {
            Stream::Out => std::io::stdout().is_terminal(),
            Stream::Err => std::io::stderr().is_terminal(),
        };
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let color = if env("NO_COLOR").is_some() {
            false
        } else if env("CLICOLOR_FORCE").is_some_and(|v| v != "0") {
            true
        } else {
            is_tty
        };
        let width = env("COLUMNS")
            .and_then(|c| c.trim().parse::<usize>().ok())
            .filter(|w| *w > 0)
            .or_else(|| {
                if is_tty {
                    terminal_size::terminal_size().map(|(w, _)| w.0 as usize)
                } else {
                    None
                }
            })
            .unwrap_or(DEFAULT_WIDTH)
            .min(MAX_WIDTH);
        Self { color, width }
    }

    fn paint(&self, code: &str, s: &str) -> String {
        if self.color && !s.is_empty() {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    /// 品牌字样，主色。
    pub fn brand(&self, s: &str) -> String {
        self.paint(&format!("1;{INDIGO}"), s)
    }

    /// 粗体强调（用于目标标题、小节标题）。
    pub fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }

    /// 当前焦点（正在看的那个对象的 ID），主色。
    pub fn focus(&self, s: &str) -> String {
        self.paint(INDIGO, s)
    }

    /// 次要信息：暗色。
    pub fn dim(&self, s: &str) -> String {
        self.paint(DIM, s)
    }

    /// 细横线分隔，填满终端宽度。
    pub fn rule(&self) -> String {
        self.dim(&"─".repeat(self.width))
    }

    /// 小节标题：粗体标题 + 右侧暗色细线延伸。
    pub fn section(&self, title: &str) -> String {
        let tw = width(title);
        let fill = self.width.saturating_sub(tw + 1);
        if fill == 0 {
            self.bold(title)
        } else {
            format!("{} {}", self.bold(title), self.dim(&"─".repeat(fill)))
        }
    }

    /// 紧凑进度条：`━━── 2/4`（全满用绿，部分用靛，剩余暗色）。
    pub fn progress(&self, done: usize, total: usize, slots: usize) -> String {
        if total == 0 || slots == 0 {
            return String::new();
        }
        let filled = ((done * slots) + (total / 2)) / total;
        let filled = filled.min(slots);
        let rest = slots - filled;
        let bar_done = if filled == 0 {
            String::new()
        } else if done >= total {
            self.paint(GREEN, &"━".repeat(filled))
        } else {
            self.paint(INDIGO, &"━".repeat(filled))
        };
        let bar_rest = self.dim(&"─".repeat(rest));
        format!("{bar_done}{bar_rest} {done}/{total}")
    }

    /// 上了语义色的记号。`○ ● · →` 不带语义色。
    pub fn mark(&self, m: Mark) -> String {
        match m {
            Mark::Verified => self.paint(GREEN, m.symbol()),
            Mark::Failed => self.paint(RED, m.symbol()),
            Mark::Attention => self.paint(AMBER, m.symbol()),
            Mark::Sep | Mark::Next => self.dim(m.symbol()),
            Mark::Open | Mark::Active => m.symbol().to_string(),
        }
    }

    /// 用 ` · ` 连接的元数据，整段暗色。
    pub fn meta(&self, parts: &[String]) -> String {
        let parts: Vec<&str> = parts
            .iter()
            .map(String::as_str)
            .filter(|p| !p.is_empty())
            .collect();
        self.dim(&parts.join(" · "))
    }

    /// 一行：左边是记号、ID 和标题，右边对齐写元数据（暗色）。
    ///
    /// `indent` 和 `lead`（记号加 ID 等不可截断的部分）原样保留，只截断 `title`。
    /// `lead` 和 `right` 传未上色的纯文本，由这里决定样式。
    pub fn row(&self, indent: usize, lead: &str, title: &str, right: &str) -> String {
        let pad = " ".repeat(indent);
        let lead_w = width(lead);
        let right_w = width(right);
        let fixed = indent + lead_w + if lead.is_empty() { 0 } else { 2 };
        let gap = if right.is_empty() { 0 } else { 2 };
        let avail = self.width.saturating_sub(fixed + right_w + gap).max(8);
        let title = truncate(title, avail);
        let used = fixed + width(&title);
        let mut s = pad;
        if !lead.is_empty() {
            s.push_str(lead);
            s.push_str("  ");
        }
        s.push_str(&title);
        if !right.is_empty() {
            let spaces = self.width.saturating_sub(used + right_w).max(2);
            s.push_str(&" ".repeat(spaces));
            s.push_str(&self.dim(right));
        }
        s
    }

    /// 下一步：`→ <命令>`，说明以 `#` 注释跟在后面，整行粘贴进 shell 也能执行。
    pub fn next(&self, raw: &str) -> String {
        let (cmd, note) = split_next(raw);
        match note {
            Some(n) => format!(
                "{} {}  {}",
                self.mark(Mark::Next),
                cmd,
                self.dim(&format!("# {n}"))
            ),
            None => format!("{} {}", self.mark(Mark::Next), cmd),
        }
    }

    /// 需要你的事：`! <正文>`。
    pub fn attention(&self, text: &str) -> String {
        format!("{} {}", self.mark(Mark::Attention), text)
    }
}

/// 字符串在终端里占的列数（CJK 算两列）。
pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

/// 右补空格到 `w` 列（按显示宽度，CJK 算两列）。同一列表里的 ID 按最宽的补齐，标题列才对齐。
pub fn pad(s: &str, w: usize) -> String {
    let n = w.saturating_sub(width(s));
    format!("{s}{}", " ".repeat(n))
}

/// 一组字符串里最宽的显示宽度。
pub fn max_width<'a>(items: impl IntoIterator<Item = &'a str>) -> usize {
    items.into_iter().map(width).max().unwrap_or(0)
}

/// 截断到 `max` 列，超出时以 `…` 结尾。
pub fn truncate(s: &str, max: usize) -> String {
    if width(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut w = 0;
    for ch in s.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if w + cw + 1 > max {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

/// 把 `说明：命令（补充）` 拆成可粘贴的命令和说明。
/// 冒号后面不是命令时原样返回。
pub fn split_next(raw: &str) -> (String, Option<String>) {
    let raw = raw.trim();
    let Some((label, rest)) = raw.split_once('：') else {
        return (raw.to_string(), None);
    };
    let rest = rest.trim();
    let looks_like_cmd = ["cadre ", "git ", "cargo ", "export "]
        .iter()
        .any(|p| rest.starts_with(p));
    if !looks_like_cmd {
        return (raw.to_string(), None);
    }
    let (cmd, extra) = match rest.split_once('（') {
        Some((c, e)) => (c.trim(), Some(e.trim_end_matches('）').trim())),
        None => (rest, None),
    };
    let cmd = cmd.trim_end_matches('…').trim().to_string();
    let note = match extra {
        Some(e) if !e.is_empty() => format!("{label}；{e}"),
        _ => label.to_string(),
    };
    (cmd, Some(note))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncates_by_display_width_and_keeps_ellipsis() {
        assert_eq!(truncate("abcdef", 10), "abcdef");
        assert_eq!(truncate("abcdef", 4), "abc…");
        assert_eq!(truncate("交接包与闸门", 7), "交接包…");
        assert!(width(&truncate("交接包与闸门给出命令", 9)) <= 9);
    }

    #[test]
    fn row_never_truncates_the_id() {
        let s = Style::plain(30);
        let r = s.row(2, "● C-123", "一个非常非常非常长的承诺标题", "S-5");
        assert!(r.contains("● C-123"), "{r}");
        assert!(r.contains('…'), "{r}");
        assert!(r.ends_with("S-5"), "{r}");
        assert!(width(&r) <= 30, "{r}");
    }

    #[test]
    fn pad_aligns_by_display_width() {
        assert_eq!(pad("C-1", 4), "C-1 ");
        assert_eq!(pad("C-10", 4), "C-10");
        assert_eq!(pad("C-100", 4), "C-100", "超宽不截断");
        assert_eq!(width(&pad("目标", 6)), 6);
        assert_eq!(max_width(["G-1", "G-12", "目标"]), 4);
        let s = Style::plain(40);
        let a = s.row(2, &format!("● {}", pad("C-1", 4)), "标题", "");
        let b = s.row(2, &format!("● {}", pad("C-10", 4)), "标题", "");
        assert_eq!(a.find("标题"), b.find("标题"), "{a}\n{b}");
    }

    #[test]
    fn next_splits_label_and_command() {
        assert_eq!(
            split_next("取交接包：cadre brief"),
            ("cadre brief".into(), Some("取交接包".into()))
        );
        assert_eq!(
            split_next("开工：cadre join --scope C-1（或 cadre serve 自动派工）"),
            (
                "cadre join --scope C-1".into(),
                Some("开工；或 cadre serve 自动派工".into())
            )
        );
        assert_eq!(
            split_next("先看看：没有命令"),
            ("先看看：没有命令".into(), None)
        );
        let s = Style::plain(80);
        assert_eq!(s.next("取交接包：cadre brief"), "→ cadre brief  # 取交接包");
    }

    #[test]
    fn plain_style_has_no_escape_codes() {
        let s = Style::plain(80);
        assert_eq!(s.mark(Mark::Failed), "✕");
        assert_eq!(s.dim("x"), "x");
        let c = Style {
            color: true,
            width: 80,
        };
        assert!(c.mark(Mark::Verified).contains("\x1b[32m"));
    }
}
