//! 数值判定（VER-2 扩展）与检查文本的解析。
//!
//! 检查文本是一条 shell 命令，前面可以加若干标记：
//!
//! - `[json $.coverage >= 80] <命令>`：命令退出码为 0，且标准输出是 JSON、按路径取到的值满足比较；
//! - `[fails_on_base] <命令>`：反证检查（VER-8），命令还要在基线 sha 上失败。
//!
//! 标记可以叠加，顺序不限。不是这两种标记的 `[` 开头（例如 `[ -f x ]`）按命令原样处理。

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Check, Expect};

/// 比较运算。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CmpOp {
    Eq,
    Ne,
    Ge,
    Le,
    Gt,
    Lt,
}

impl CmpOp {
    pub fn symbol(self) -> &'static str {
        match self {
            CmpOp::Eq => "==",
            CmpOp::Ne => "!=",
            CmpOp::Ge => ">=",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Lt => "<",
        }
    }
}

/// 对 JSON 输出的一次判定：`path op value`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonExpect {
    /// 简化的 JSONPath：`$`、`.key`、`[n]`、`["key"]`。
    pub path: String,
    pub op: CmpOp,
    /// 期望值的原文：能解析成数字就按数字比，否则按 JSON 字面量（true/false/null/字符串）比。
    pub value: String,
}

impl JsonExpect {
    pub fn describe(&self) -> String {
        format!("{} {} {}", self.path, self.op.symbol(), self.value)
    }

    /// 在 `doc` 上判定。`Err` 是没法判定的原因（路径不存在、类型不能比较）。
    pub fn eval(&self, doc: &Value) -> std::result::Result<bool, String> {
        let got = select(doc, &self.path)?;
        let want = literal(&self.value);
        if let (Some(a), Some(b)) = (got.as_f64(), want.as_f64()) {
            return Ok(match self.op {
                CmpOp::Eq => a == b,
                CmpOp::Ne => a != b,
                CmpOp::Ge => a >= b,
                CmpOp::Le => a <= b,
                CmpOp::Gt => a > b,
                CmpOp::Lt => a < b,
            });
        }
        match self.op {
            CmpOp::Eq => Ok(got == &want),
            CmpOp::Ne => Ok(got != &want),
            _ => Err(format!(
                "{} 取到 {}，不是数字，不能做 {} 比较",
                self.path,
                got,
                self.op.symbol()
            )),
        }
    }
}

fn literal(s: &str) -> Value {
    let s = s.trim();
    serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.to_string()))
}

/// 按简化 JSONPath 取值。
pub fn select<'a>(doc: &'a Value, path: &str) -> std::result::Result<&'a Value, String> {
    let p = path.trim();
    let rest = p
        .strip_prefix('$')
        .ok_or_else(|| format!("路径 `{p}` 要以 $ 开头"))?;
    let mut cur = doc;
    let mut chars = rest.char_indices().peekable();
    let bytes = rest;
    while let Some((i, c)) = chars.next() {
        match c {
            '.' => {
                let start = i + 1;
                let mut end = bytes.len();
                while let Some(&(j, d)) = chars.peek() {
                    if d == '.' || d == '[' {
                        end = j;
                        break;
                    }
                    chars.next();
                }
                let key = &bytes[start..end];
                if key.is_empty() {
                    return Err(format!("路径 `{p}` 里有空的键"));
                }
                cur = cur
                    .get(key)
                    .ok_or_else(|| format!("路径 `{p}` 在 `{key}` 处取不到值"))?;
            }
            '[' => {
                let start = i + 1;
                let end = bytes[start..]
                    .find(']')
                    .map(|k| start + k)
                    .ok_or_else(|| format!("路径 `{p}` 的 [ 没有闭合"))?;
                let inner = bytes[start..end].trim();
                while let Some(&(j, _)) = chars.peek() {
                    chars.next();
                    if j == end {
                        break;
                    }
                }
                if let Some(k) = inner
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .or_else(|| inner.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                {
                    cur = cur
                        .get(k)
                        .ok_or_else(|| format!("路径 `{p}` 在 `{k}` 处取不到值"))?;
                } else {
                    let n: usize = inner
                        .parse()
                        .map_err(|_| format!("路径 `{p}` 的下标 `{inner}` 不是非负整数"))?;
                    cur = cur
                        .get(n)
                        .ok_or_else(|| format!("路径 `{p}` 的下标 {n} 越界"))?;
                }
            }
            _ => return Err(format!("路径 `{p}` 在第 {} 个字符处无法解析", i + 2)),
        }
    }
    Ok(cur)
}

fn parse_expect(body: &str) -> std::result::Result<JsonExpect, String> {
    // 先匹配两个字符的运算符，避免把 >= 拆成 >。
    const OPS: [(&str, CmpOp); 6] = [
        (">=", CmpOp::Ge),
        ("<=", CmpOp::Le),
        ("==", CmpOp::Eq),
        ("!=", CmpOp::Ne),
        (">", CmpOp::Gt),
        ("<", CmpOp::Lt),
    ];
    for (sym, op) in OPS {
        if let Some(i) = body.find(sym) {
            let path = body[..i].trim();
            let value = body[i + sym.len()..].trim();
            if path.is_empty() || value.is_empty() {
                break;
            }
            validate_path(path)?;
            return Ok(JsonExpect {
                path: path.to_string(),
                op,
                value: value.to_string(),
            });
        }
    }
    Err(format!(
        "`[json {body}]` 写法不对，应为 `[json <路径> <运算符> <值>]`，例如 `[json $.coverage >= 80]`"
    ))
}

/// 只做语法检查：在一个能接住任何路径的值上走一遍不现实，这里按字符规则校验。
fn validate_path(path: &str) -> std::result::Result<(), String> {
    if !path.starts_with('$') {
        return Err(format!("路径 `{path}` 要以 $ 开头"));
    }
    if path.matches('[').count() != path.matches(']').count() {
        return Err(format!("路径 `{path}` 的方括号不配对"));
    }
    Ok(())
}

impl Check {
    /// 解析检查文本（见模块说明）。
    pub fn parse(spec: &str) -> std::result::Result<Check, String> {
        let mut rest = spec.trim();
        let mut expect = Expect::Exit0;
        let mut fails_on_base = false;
        loop {
            if let Some(r) = rest.strip_prefix("[fails_on_base]") {
                fails_on_base = true;
                rest = r.trim_start();
            } else if let Some(r) = rest.strip_prefix("[json ") {
                let end = r
                    .find(']')
                    .ok_or_else(|| "`[json …` 没有闭合的 ]".to_string())?;
                // 路径里可能有 [n]：找与开头配对的 ]。
                let end = matching_close(r).unwrap_or(end);
                expect = Expect::Json(parse_expect(&r[..end])?);
                rest = r[end + 1..].trim_start();
            } else {
                break;
            }
        }
        if rest.is_empty() {
            return Err(format!("检查 `{spec}` 没有命令"));
        }
        Ok(Check {
            run: rest.to_string(),
            expect,
            fails_on_base,
        })
    }

    /// 还原成检查文本，`Check::parse(c.spec()) == c`。
    pub fn spec(&self) -> String {
        let mut s = String::new();
        if self.fails_on_base {
            s.push_str("[fails_on_base] ");
        }
        if let Expect::Json(j) = &self.expect {
            s.push_str(&format!("[json {}] ", j.describe()));
        }
        s.push_str(self.run.trim());
        s
    }
}

/// `r` 是 `[json ` 之后的部分，返回与外层 `[` 配对的 `]` 的位置。
fn matching_close(r: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in r.char_indices() {
        match c {
            '[' => depth += 1,
            ']' if depth == 0 => return Some(i),
            ']' => depth -= 1,
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn plain_and_shell_test_commands_stay_exit0() {
        let c = Check::parse("cargo test").unwrap();
        assert_eq!(c.expect, Expect::Exit0);
        assert!(!c.fails_on_base);
        let c = Check::parse("[ -f Cargo.toml ]").unwrap();
        assert_eq!(c.run, "[ -f Cargo.toml ]");
    }

    #[test]
    fn tags_parse_and_roundtrip() {
        let c = Check::parse("[fails_on_base] [json $.items[0].n >= 80] ./cov.sh").unwrap();
        assert!(c.fails_on_base);
        assert_eq!(c.run, "./cov.sh");
        match &c.expect {
            Expect::Json(j) => {
                assert_eq!(j.path, "$.items[0].n");
                assert_eq!(j.op, CmpOp::Ge);
                assert_eq!(j.value, "80");
            }
            e => panic!("{e:?}"),
        }
        assert_eq!(Check::parse(&c.spec()).unwrap(), c);
        assert!(Check::parse("[json $.x] cmd").is_err());
        assert!(Check::parse("[fails_on_base]").is_err());
    }

    #[test]
    fn eval_numbers_and_literals() {
        let doc = json!({"cov": 81.5, "ok": true, "a": [{"b": "x"}], "k y": 3});
        let e = |s: &str| match Check::parse(&format!("[json {s}] c")).unwrap().expect {
            Expect::Json(j) => j.eval(&doc),
            _ => unreachable!(),
        };
        assert_eq!(e("$.cov >= 80"), Ok(true));
        assert_eq!(e("$.cov < 80"), Ok(false));
        assert_eq!(e("$.ok == true"), Ok(true));
        assert_eq!(e("$.a[0].b == \"x\""), Ok(true));
        assert_eq!(e("$.a[0].b == x"), Ok(true));
        assert_eq!(e("$[\"k y\"] == 3"), Ok(true));
        assert!(e("$.missing > 1").is_err());
        assert!(e("$.a[0].b > 1").is_err());
    }
}
