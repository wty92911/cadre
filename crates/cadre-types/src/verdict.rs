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

    /// 在 `doc` 上判定。`Err` 是没法判定的原因（路径不存在、类型不一致、类型不能比较）。
    ///
    /// 规则（治理 §4.1）：
    /// - 两边都是数字：按数值比较；整数之间精确比较，整数与小数混比也精确，不经 f64 截断；
    /// - 期望值是 `null`：`==` 问取到的是不是 null，`!=` 问不是 null；
    /// - 其他情况两边 JSON 类型必须相同，不做隐式转换（字符串 `"0"` 和数字 `0` 无法判定）；
    ///   字符串、布尔、数组、对象只支持 `==`、`!=`。
    pub fn eval(&self, doc: &Value) -> std::result::Result<bool, String> {
        use std::cmp::Ordering;
        let got = select(doc, &self.path)?;
        let want = literal(&self.value);
        let by_ord = |o: Ordering| match self.op {
            CmpOp::Eq => o == Ordering::Equal,
            CmpOp::Ne => o != Ordering::Equal,
            CmpOp::Ge => o != Ordering::Less,
            CmpOp::Le => o != Ordering::Greater,
            CmpOp::Gt => o == Ordering::Greater,
            CmpOp::Lt => o == Ordering::Less,
        };
        if let (Value::Number(a), Value::Number(b)) = (got, &want) {
            return match cmp_numbers(a, b) {
                Some(o) => Ok(by_ord(o)),
                None => Err(format!(
                    "{} 取到 {got}，无法与 {} 比较",
                    self.path, self.value
                )),
            };
        }
        if want.is_null() && matches!(self.op, CmpOp::Eq | CmpOp::Ne) {
            return Ok((self.op == CmpOp::Eq) == got.is_null());
        }
        if kind(got) != kind(&want) {
            return Err(format!(
                "{} 取到{} {got}，期望值 {} 是{}，类型不一致，不做隐式转换",
                self.path,
                kind(got),
                self.value,
                kind(&want)
            ));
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

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "布尔",
        Value::Number(_) => "数字",
        Value::String(_) => "字符串",
        Value::Array(_) => "数组",
        Value::Object(_) => "对象",
    }
}

/// 精确的数值比较：整数用 i128，整数与小数混比时把小数拆成整数部分和小数部分再比。
fn cmp_numbers(a: &serde_json::Number, b: &serde_json::Number) -> Option<std::cmp::Ordering> {
    fn int(n: &serde_json::Number) -> Option<i128> {
        n.as_i64()
            .map(i128::from)
            .or_else(|| n.as_u64().map(i128::from))
    }
    match (int(a), int(b)) {
        (Some(x), Some(y)) => Some(x.cmp(&y)),
        (Some(x), None) => cmp_int_float(x, b.as_f64()?),
        (None, Some(y)) => cmp_int_float(y, a.as_f64()?).map(std::cmp::Ordering::reverse),
        (None, None) => a.as_f64()?.partial_cmp(&b.as_f64()?),
    }
}

fn cmp_int_float(i: i128, f: f64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if f.is_nan() {
        return None;
    }
    // 2^127：超出 i128 的小数直接比大小。
    const LIM: f64 = 170141183460469231731687303715884105728.0;
    if f >= LIM {
        return Some(Ordering::Less);
    }
    if f < -LIM {
        return Some(Ordering::Greater);
    }
    let t = f.trunc();
    // 整数值的 f64 在 i128 范围内转换是精确的。
    match i.cmp(&(t as i128)) {
        Ordering::Equal => 0.0f64.partial_cmp(&(f - t)),
        o => Some(o),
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
                if matches!(expect, Expect::Json(_)) {
                    return Err(format!(
                        "检查 `{spec}` 有多个 [json …] 标记；一条检查只能有一个数值判定，\
                         要同时满足多个条件就拆成多条检查"
                    ));
                }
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

    // 审计 001 第 3 项：重复的 JSON 标记不能互相覆盖。
    #[test]
    fn audit3_duplicate_json_tags_rejected() {
        assert!(Check::parse("[json $.bad == false] [json $.ok == true] c").is_err());
    }

    fn eval_on(doc: &Value, s: &str) -> std::result::Result<bool, String> {
        match Check::parse(&format!("[json {s}] c")).unwrap().expect {
            Expect::Json(j) => j.eval(doc),
            _ => unreachable!(),
        }
    }

    // 审计 001 第 3 项：整数精确比较，不经 f64。
    #[test]
    fn audit3_integers_compare_exactly() {
        let doc = json!({"n": 9007199254740992u64, "m": u64::MAX, "neg": -9007199254740993i64, "f": 9007199254740992.0});
        assert_eq!(eval_on(&doc, "$.n >= 9007199254740993"), Ok(false));
        assert_eq!(eval_on(&doc, "$.n < 9007199254740993"), Ok(true));
        assert_eq!(eval_on(&doc, "$.n == 9007199254740993"), Ok(false));
        assert_eq!(eval_on(&doc, "$.n != 9007199254740993"), Ok(true));
        assert_eq!(eval_on(&doc, "$.m > 18446744073709551614"), Ok(true));
        assert_eq!(eval_on(&doc, "$.neg < -9007199254740992"), Ok(true));
        // 整数与小数混比也精确：9007199254740993 > 9007199254740992.0。
        assert_eq!(eval_on(&doc, "$.f < 9007199254740993"), Ok(true));
        assert_eq!(eval_on(&doc, "$.n == 9007199254740992.0"), Ok(true));
        assert_eq!(eval_on(&json!({"k": 3}), "$.k < 3.5"), Ok(true));
    }

    // 审计 001 第 3 项：数值与字符串不做隐式转换，类型不一致无法判定。
    #[test]
    fn audit3_number_vs_string_not_converted() {
        let doc = json!({"s": "0", "n": 0, "t": true, "z": null});
        assert!(eval_on(&doc, "$.s != 0").is_err());
        assert!(eval_on(&doc, "$.s == 0").is_err());
        assert!(eval_on(&doc, "$.n != \"0\"").is_err());
        assert!(eval_on(&doc, "$.t != 1").is_err());
        assert_eq!(eval_on(&doc, "$.s == \"0\""), Ok(true));
        assert_eq!(eval_on(&doc, "$.s != \"1\""), Ok(true));
        // null 字面量只问"是不是 null"。
        assert_eq!(eval_on(&doc, "$.z == null"), Ok(true));
        assert_eq!(eval_on(&doc, "$.n != null"), Ok(true));
        assert_eq!(eval_on(&doc, "$.n == null"), Ok(false));
    }

    // 审计 001 低项：根标量可判定。
    #[test]
    fn audit_low_root_scalar() {
        assert_eq!(eval_on(&json!(90), "$ >= 80"), Ok(true));
        assert_eq!(eval_on(&json!("x"), "$ == x"), Ok(true));
        assert_eq!(eval_on(&Value::Null, "$ == null"), Ok(true));
    }
}
