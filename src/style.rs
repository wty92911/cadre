//! 终端呈现样式：遵守 docs/design/09-design-language.md。
//! 主色靛（#3D5A80 / ANSI 61），三语义色（绿 ✓ / 红 ✕ / 琥珀 !），支持 NO_COLOR 与管道 BrokenPipe 静默退出。

use std::io::{IsTerminal, Write};

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const INDIGO: &str = "38;5;61";
const GREEN: &str = "32";
const RED: &str = "31";
const AMBER: &str = "33";
const DIM: &str = "2";

const DEFAULT_WIDTH: usize = 88;
const MAX_WIDTH: usize = 104;

#[derive(Debug, Clone, Copy)]
pub struct Style {
    pub color: bool,
    pub width: usize,
}

impl Style {
    pub fn stdout() -> Self {
        let is_tty = std::io::stdout().is_terminal();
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

    pub fn brand(&self, s: &str) -> String {
        self.paint(&format!("1;{INDIGO}"), s)
    }

    pub fn bold(&self, s: &str) -> String {
        self.paint("1", s)
    }

    pub fn indigo(&self, s: &str) -> String {
        self.paint(INDIGO, s)
    }

    pub fn green(&self, s: &str) -> String {
        self.paint(GREEN, s)
    }

    pub fn amber(&self, s: &str) -> String {
        self.paint(AMBER, s)
    }

    pub fn red(&self, s: &str) -> String {
        self.paint(RED, s)
    }

    pub fn dim(&self, s: &str) -> String {
        self.paint(DIM, s)
    }

    pub fn rule(&self) -> String {
        self.dim(&"─".repeat(self.width))
    }

    pub fn section(&self, title: &str) -> String {
        let tw = width(title);
        let fill = self.width.saturating_sub(tw + 1);
        if fill == 0 {
            self.bold(title)
        } else {
            format!("{} {}", self.bold(title), self.dim(&"─".repeat(fill)))
        }
    }

    pub fn row(&self, lead: &str, title: &str, right: &str) -> String {
        let lw = width(lead);
        let rw = width(right);
        let fixed = lw + if lead.is_empty() { 0 } else { 2 };
        let gap = if right.is_empty() { 0 } else { 2 };
        let avail = self.width.saturating_sub(fixed + rw + gap).max(10);
        let t = truncate(title, avail);
        let used = fixed + width(&t);
        let mut s = String::new();
        if !lead.is_empty() {
            s.push_str(lead);
            s.push_str("  ");
        }
        s.push_str(&t);
        if !right.is_empty() {
            let spaces = self.width.saturating_sub(used + rw).max(2);
            s.push_str(&" ".repeat(spaces));
            s.push_str(&self.dim(right));
        }
        s
    }
}

pub fn width(s: &str) -> usize {
    UnicodeWidthStr::width(s)
}

pub fn pad(s: &str, w: usize) -> String {
    let n = w.saturating_sub(width(s));
    format!("{s}{}", " ".repeat(n))
}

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

/// 写一行到 stdout，遇到 `BrokenPipe` 静默忽略，不 panic。
pub fn write_stdout(text: &str) {
    let mut out = std::io::stdout().lock();
    if let Err(e) = writeln!(out, "{text}")
        && e.kind() != std::io::ErrorKind::BrokenPipe
    {
        let _ = writeln!(std::io::stderr(), "写入标准输出失败：{e}");
    }
}

pub fn ago(ts_secs: u64, now_secs: u64) -> String {
    let diff = now_secs.saturating_sub(ts_secs);
    match diff {
        0..=59 => "刚刚".into(),
        60..=3599 => format!("{} 分钟前", diff / 60),
        3600..=86399 => format!("{} 小时前", diff / 3600),
        _ => format!("{} 天前", diff / 86400),
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
