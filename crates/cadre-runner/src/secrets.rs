//! 抢救前识别疑似凭据（审计 002 N5）：路径规则加内容特征。
//!
//! 只看文件名会被改名、硬链接的副本绕过，所以内容（暂存区里将要提交的那份）也要看。
//! 宁可多留不可多交：误判只是让下一班多看一眼目录，漏判就是凭据进了提交。

/// 文件名像凭据（只看最后一段，不区分大小写）。
fn sensitive_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let exact = [
        ".env",
        ".netrc",
        "_netrc",
        ".pgpass",
        ".git-credentials",
        ".npmrc",
        ".pypirc",
        ".htpasswd",
        "credentials",
        "credentials.json",
        "authorized_keys",
        "known_hosts",
    ];
    let prefixes = ["id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", ".env."];
    let suffixes = [
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".jks",
        ".keystore",
        ".ppk",
        ".asc",
        ".gpg",
        ".kdbx",
    ];
    // 环境模板（`.env.example` 等）照例进仓库，文件名不算；内容照样要过 by_content。
    let env_templates = [
        ".env.example",
        ".env.sample",
        ".env.template",
        ".env.dist",
        ".env.defaults",
    ];
    if env_templates.contains(&name.as_str()) {
        return false;
    }
    exact.contains(&name.as_str())
        || prefixes.iter().any(|p| name.starts_with(p))
        || suffixes.iter().any(|s| name.ends_with(s))
}

/// 放凭据的目录：路径里任一级目录命中就算。
const CREDENTIAL_DIRS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".docker",
    ".kube",
    ".azure",
    ".gcloud",
    ".password-store",
];

/// 按路径判定。返回原因。
pub(crate) fn by_path(path: &str) -> Option<&'static str> {
    let segments: Vec<String> = path.split('/').map(str::to_ascii_lowercase).collect();
    let (name, dirs) = segments.split_last()?;
    if dirs.iter().any(|d| CREDENTIAL_DIRS.contains(&d.as_str()))
        || dirs
            .windows(2)
            .any(|w| w[0] == ".config" && w[1] == "gcloud")
    {
        return Some("疑似凭据（凭据目录）");
    }
    sensitive_name(name).then_some("疑似凭据（文件名）")
}

/// 按内容判定。返回原因。
///
/// 按特征识别，有两头的局限：没见过格式的凭据（短口令、自定义前缀、十六进制密钥）认不出；
/// 长得像凭据的样例、随机数据、编码过的内容会被留下。所以原因写到具体是哪条特征，方便下一班核对。
pub(crate) fn by_content(bytes: &[u8]) -> Option<&'static str> {
    if binary_key(bytes) {
        return Some("疑似凭据（二进制密钥）");
    }
    let text = String::from_utf8_lossy(bytes);
    if private_key_block(&text) {
        return Some("疑似凭据（私钥块）");
    }
    if netrc_like(&text) {
        return Some("疑似凭据（.netrc 式 password 行）");
    }
    if aws_secret_assignment(&text) {
        return Some("疑似凭据（aws_secret_access_key 配置）");
    }
    let mut high_entropy = false;
    let mut rest = text.as_ref();
    let mut prev = "";
    while let Some(start) = rest.find(token_char) {
        let gap = &rest[..start];
        rest = &rest[start..];
        let end = rest.find(|c: char| !token_char(c)).unwrap_or(rest.len());
        let token = &rest[..end];
        rest = &rest[end..];
        let exempt = checksum(prev, gap, token);
        for part in token_parts(token) {
            if let Some(kind) = known_token(part) {
                return Some(kind);
            }
            high_entropy |= !exempt && high_entropy_token(part);
        }
        prev = token;
    }
    high_entropy.then_some("疑似凭据（高熵长串）")
}

/// 要检查的片段：原串，加上每段 `=` 右边的值（`KEY=value`、`--key=value`）。
/// 切词时 `=` 留在词里（base64 的填充也是 `=`），只看原串会漏掉赋值写法（审计 003 M2）。
/// `KEY: value` 和带引号的写法在切词时已经分开，不用另做。
///
/// 按连续等号段一次扫描（审计 004 B4）：每个值从一段等号之后开始，带上紧跟的下一段等号（base64 填充）为止。
/// 每个字符至多落进两个片段，总长线性；旧写法对每个 `=` 取到词尾，长串等号时平方增长。
fn token_parts(token: &str) -> impl Iterator<Item = &str> {
    let bytes = token.as_bytes();
    let mut i = 0;
    let values = std::iter::from_fn(move || {
        // 跳到下一段等号之后
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        while i < bytes.len() && bytes[i] == b'=' {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let start = i;
        while i < bytes.len() && bytes[i] != b'=' {
            i += 1;
        }
        let mut end = i;
        while end < bytes.len() && bytes[end] == b'=' {
            end += 1;
        }
        // i 停在下一段等号开头，下一轮从这里跳过它
        Some(&token[start..end])
    });
    std::iter::once(token).chain(values)
}

/// 常见锁文件里的校验和字段（审计 003 L3）：SRI 式 `sha512-<base64>`（npm、yarn、pnpm 的 integrity），
/// Go 的 `h1:<base64>`。只豁免高熵判定，已知令牌格式照查。
/// `prev`、`gap` 是前一个词和两词之间的分隔。
///
/// 豁免限制在校验和上下文和有效长度（审计 004）：SRI 必须紧跟在 `integrity` 字段后，
/// base64 长度等于对应摘要的编码长度（sha1 28、sha256 44、sha384 64、sha512 88）；
/// Go 的 `h1:` 是 sha256，长度 44。随便写个 `sha512-` 前缀的长串不再豁免。
fn checksum(prev: &str, gap: &str, token: &str) -> bool {
    let b64 = |body: &str, len: usize| {
        body.len() == len
            && body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+/=".contains(&b))
    };
    let sri = [
        ("sha1-", 28),
        ("sha256-", 44),
        ("sha384-", 64),
        ("sha512-", 88),
    ]
    .iter()
    .any(|(p, len)| token.strip_prefix(p).is_some_and(|body| b64(body, *len)));
    let in_integrity = prev.eq_ignore_ascii_case("integrity")
        && gap
            .chars()
            .all(|c| c == '"' || c == '\'' || c == ':' || c.is_whitespace());
    (in_integrity && sri) || (prev == "h1" && gap == ":" && b64(token, 44))
}

/// DER 编码的私钥、PKCS#12（ASN.1 长 SEQUENCE 开头），或 OpenPGP 私钥包（旧格式标签 5、7，新格式 0xC5、0xC7）。
fn binary_key(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(8000)];
    if !head.contains(&0) {
        return false;
    }
    match bytes {
        [0x30, 0x82, ..] | [0x30, 0x83, ..] => true,
        [b, ..] => matches!(b, 0x94..=0x97 | 0x9c..=0x9f | 0xc5 | 0xc7),
        [] => false,
    }
}

/// 私钥块的头行：`-----BEGIN <大写字母、数字、空格> PRIVATE KEY-----`（含 `PGP PRIVATE KEY BLOCK`），
/// 或 PuTTY 私钥文件头。要求头行完整，检测代码、文档里拆开写的样例（审计 003 L3）不算。
fn private_key_block(text: &str) -> bool {
    text.lines().any(|line| {
        line.trim_start().starts_with("PuTTY-User-Key-File-")
            || line.match_indices("-----BEGIN ").any(|(i, m)| {
                let rest = &line[i + m.len()..];
                let label_end = rest
                    .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == ' '))
                    .unwrap_or(rest.len());
                let (label, tail) = rest.split_at(label_end);
                tail.starts_with("-----")
                    && (label.ends_with("PRIVATE KEY") || label.ends_with("PRIVATE KEY BLOCK"))
            })
    })
}

/// `aws_secret_access_key` 后面跟 `=` 或 `:` 再跟非空的值（可带引号）才算；只提到名字不算。
fn aws_secret_assignment(text: &str) -> bool {
    const KEY: &str = "aws_secret_access_key";
    let lower = text.to_ascii_lowercase();
    lower.match_indices(KEY).any(|(i, _)| {
        let rest = lower[i + KEY.len()..].trim_start_matches([' ', '\t', '"', '\'']);
        rest.strip_prefix(['=', ':']).is_some_and(|v| {
            v.trim_start_matches([' ', '\t', '"', '\''])
                .chars()
                .next()
                .is_some_and(|c| !c.is_whitespace() && !"\"'".contains(c))
        })
    })
}

/// `.netrc` 式：有 `machine <主机>` 行，也有 `password <值>` 字段，且字段所在行以 netrc 关键字开头。
/// 代码里的 `machine |= …`、文档里的 "the password field" 不算。
fn netrc_like(text: &str) -> bool {
    let keywords = ["machine", "default", "login", "password", "account"];
    let host = |w: &str| {
        w.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c))
    };
    let mut machine = false;
    let mut password = false;
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let Some(first) = words.first() else {
            continue;
        };
        machine |= *first == "machine" && words.get(1).is_some_and(|w| host(w));
        password |= keywords.contains(first) && words.windows(2).any(|w| w[0] == "password");
    }
    machine && password
}

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-+/=.".contains(c)
}

/// 常见令牌格式。返回原因。
fn known_token(t: &str) -> Option<&'static str> {
    let tail_len = |prefix: &str, min: usize, ok: fn(char) -> bool| {
        t.strip_prefix(prefix)
            .is_some_and(|rest| rest.chars().take_while(|c| ok(*c)).count() >= min)
    };
    let alnum = |c: char| c.is_ascii_alphanumeric();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let upper_digit = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    let rules = [
        (
            "疑似凭据（AWS 访问密钥 ID）",
            ["AKIA", "ASIA", "AGPA", "AIDA", "AROA", "ANPA"]
                .iter()
                .any(|p| tail_len(p, 16, upper_digit)),
        ),
        (
            "疑似凭据（GitHub 令牌）",
            ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
                .iter()
                .any(|p| tail_len(p, 30, alnum))
                || tail_len("github_pat_", 20, word),
        ),
        ("疑似凭据（GitLab 令牌）", tail_len("glpat-", 20, word)),
        (
            "疑似凭据（Slack 令牌）",
            ["xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-"]
                .iter()
                .any(|p| tail_len(p, 10, word)),
        ),
        ("疑似凭据（Google API 密钥）", tail_len("AIza", 35, word)),
        (
            "疑似凭据（Stripe 密钥）",
            ["sk_live_", "rk_live_"]
                .iter()
                .any(|p| tail_len(p, 16, alnum)),
        ),
        ("疑似凭据（npm 令牌）", tail_len("npm_", 36, alnum)),
        ("疑似凭据（sk- 开头的 API 密钥）", tail_len("sk-", 20, word)),
        ("疑似凭据（JWT）", jwt(t)),
    ];
    rules.iter().find(|(_, hit)| *hit).map(|(why, _)| *why)
}

fn jwt(t: &str) -> bool {
    let parts: Vec<&str> = t.split('.').collect();
    parts.len() == 3
        && parts[0].starts_with("eyJ")
        && parts[1].starts_with("eyJ")
        && parts.iter().all(|p| p.len() >= 10)
}

/// 高熵长串：≥ 32 个字符、大小写字母和数字都有、香农熵 ≥ 4.3 比特/字符。
/// 纯十六进制（提交号、校验和）大小写不会混着出现，所以不算；带 `.` 的是域名、文件名、版本号，也不算。
fn high_entropy_token(t: &str) -> bool {
    const MIN_LEN: usize = 32;
    const MIN_BITS: f64 = 4.3;
    if t.len() < MIN_LEN
        || t.contains('.')
        || !t.chars().any(|c| c.is_ascii_uppercase())
        || !t.chars().any(|c| c.is_ascii_lowercase())
        || !t.chars().any(|c| c.is_ascii_digit())
    {
        return false;
    }
    let mut counts = [0usize; 128];
    for b in t.bytes() {
        counts[usize::from(b & 0x7f)] += 1;
    }
    let n = t.len() as f64;
    let bits: f64 = counts
        .iter()
        .filter(|c| **c > 0)
        .map(|c| {
            let p = *c as f64 / n;
            -p * p.log2()
        })
        .sum();
    bits >= MIN_BITS
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 运行时拼出来，免得测试源码本身被当成泄露的凭据。
    fn fake(prefix: &str, body: &str) -> String {
        format!("{prefix}{body}")
    }

    #[test]
    fn paths() {
        for p in [
            ".env",
            "a/.env.local",
            "k/id_ed25519",
            "x/server.PEM",
            ".ssh/config",
            "home/.ssh/anything",
            "u/.aws/config",
            ".gnupg/pubring.kbx",
            "h/.config/gcloud/application_default_credentials.json",
            "h/.kube/config",
        ] {
            assert!(by_path(p).is_some(), "{p}");
        }
        for p in [
            "src/main.rs",
            "ssh/config",
            "docs/aws.md",
            "config",
            ".config/x",
        ] {
            assert_eq!(by_path(p), None, "{p}");
        }
    }

    #[test]
    fn contents() {
        let begin = fake("-----BEGIN ", "OPENSSH PRIVATE KEY-----");
        let rsa = fake("-----BEGIN ", "RSA PRIVATE KEY-----");
        let pgp = fake("-----BEGIN ", "PGP PRIVATE KEY BLOCK-----");
        let gh = ["gh", "p_0123456789abcdefghij", "ABCDEFGHIJklmnop"].concat();
        let aws = fake("AK", "IAABCDEFGHIJKLMNOP");
        let slack = fake("xo", "xb-1234567890-abcdefghij");
        let google = ["AI", "zaSyA0123456789", "abcdefghijklmnopqrstu"].concat();
        let sk = fake("sk-", "ant-api03-abcdefghijklmnopqrstuvwxyz");
        let jwt = fake(
            "eyJ",
            "hbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJlLXZhbHVl",
        );
        let entropy = fake("q8Zr2LxW0vNc7TbKe4", "YmHs1PjGa9DfUo");
        let netrc = "machine example.com\n  login me\n  password hunter2\n";
        for body in [
            format!("{begin}\nabc\n"),
            format!("x = \"{rsa}\""),
            pgp,
            format!("token={gh}"),
            format!("[default]\nkey = {aws}\n"),
            slack,
            google,
            format!("KEY={sk}"),
            format!("Authorization: Bearer {jwt}"),
            format!("value: {entropy}"),
            netrc.to_string(),
            fake("[default]\naws_secret_", "access_key = x\n"),
            fake("PuTTY-User-Key-File-", "3: ssh-ed25519\n"),
        ] {
            assert!(by_content(body.as_bytes()).is_some(), "{body}");
        }
        let mut der = vec![0x30, 0x82, 0x04, 0xa4, 0x02, 0x01, 0x00];
        der.extend([0u8; 16]);
        assert!(by_content(&der).is_some());
    }

    #[test]
    fn ordinary_files_pass() {
        let hex = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
        for body in [
            "fn main() { println!(\"hello\"); }\n".to_string(),
            format!("checksum = \"{hex}\"\n"),
            "commit 44b2d0d1c7a3e5f6a7b8c9d0e1f2a3b4c5d6e7f8\n".to_string(),
            "see crates/cadre-runner/src/dispatch/tests.rs for details\n".to_string(),
            "a very_long_snake_case_identifier_without_any_digits_here\n".to_string(),
            "uuid 123e4567-e89b-12d3-a456-426614174000\n".to_string(),
            "the password field is required\n".to_string(),
            "see http://www.apache.org/licenses/LICENSE-2.0\n".to_string(),
        ] {
            assert_eq!(by_content(body.as_bytes()), None, "{body}");
        }
        // 普通二进制（PNG 头）不算
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend([0u8; 16]);
        assert_eq!(by_content(&png), None);
    }

    /// 审计 003 M2：同一组合成样例，单独出现能认出，写成赋值后也要认出，而且认成同一种。
    #[test]
    fn assignments_are_checked_on_the_value() {
        let aws = fake("AK", "IAABCDEFGHIJKLMNOP");
        let jwt = fake(
            "eyJ",
            "hbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJlLXZhbHVl",
        );
        let gh = ["gh", "p_0123456789abcdefghij", "ABCDEFGHIJklmnop"].concat();
        for (sample, why) in [
            (&aws, "AWS 访问密钥 ID"),
            (&jwt, "JWT"),
            (&gh, "GitHub 令牌"),
        ] {
            for body in [
                sample.to_string(),
                format!("KEY={sample}"),
                format!("export KEY={sample}\n"),
                format!("KEY=\"{sample}\""),
                format!("KEY='{sample}'"),
                format!("KEY: {sample}"),
                format!("key: \"{sample}\""),
                format!("--token={sample}"),
                format!("a=b={sample}"),
                format!("{{\"key\":\"{sample}\"}}"),
            ] {
                let got = by_content(body.as_bytes());
                assert!(got.is_some_and(|g| g.contains(why)), "{body} → {got:?}");
            }
        }
        // 高熵长串写成赋值也一样
        let entropy = fake("q8Zr2LxW0vNc7TbKe4", "YmHs1PjGa9DfUo");
        assert_eq!(
            by_content(format!("SEED={entropy}").as_bytes()),
            Some("疑似凭据（高熵长串）")
        );
    }

    /// 审计 004 B4：长串等号按连续段一次扫描，耗时随长度线性增长。
    #[test]
    fn long_equals_runs_scan_linearly() {
        let time = |n: usize| {
            let line = "=".repeat(n);
            let mixed = "a=".repeat(n / 2);
            let started = std::time::Instant::now();
            for _ in 0..3 {
                assert_eq!(by_content(line.as_bytes()), None);
                assert_eq!(by_content(mixed.as_bytes()), None);
            }
            started.elapsed().as_secs_f64()
        };
        time(1024); // 预热
        let small = time(8 * 1024).max(1e-4);
        let large = time(64 * 1024);
        // 线性时 8 倍长度约 8 倍耗时；平方增长约 64 倍。留余量给调度抖动
        assert!(
            large / small < 32.0,
            "8 KiB {small:.5}s, 64 KiB {large:.5}s"
        );
        // 赋值值照查，填充跟着值走
        let aws = fake("AK", "IAABCDEFGHIJKLMNOP");
        assert!(by_content(format!("x===={aws}====").as_bytes()).is_some());
        let entropy = fake("q8Zr2LxW0vNc7TbKe4", "YmHs1PjGa9DfUo");
        assert!(by_content(format!("A=B={entropy}==").as_bytes()).is_some());
    }

    /// 审计 004：校验和豁免只在 integrity 字段或 go.sum 的 h1: 后、且长度符合摘要编码时成立。
    #[test]
    fn checksum_exemption_needs_context_and_length() {
        let body88 = [
            "Gd7Xn+0p1Zr5Lq2Wm8Kc3Vt9Yb4Hs6",
            "Ja0Fe1Ug7Io2Pk3Nl5Mq8Rs9Tu0Vw1",
            "Xy2Za3Bc4De5Fg6Hi7Jk8Lm9No==",
        ]
        .concat();
        assert_eq!(
            by_content(format!("integrity sha512-{body88}").as_bytes()),
            None
        );
        // 没有 integrity 上下文
        assert!(by_content(format!("token sha512-{body88}").as_bytes()).is_some());
        // 长度不符
        assert!(by_content(format!("integrity sha512-{body88}AbC9").as_bytes()).is_some());
        assert!(by_content(format!("integrity sha256-{body88}").as_bytes()).is_some());
        let h1 = ["Zx9Q2wE3rT4yU5iO6pA7s", "D8fG9hJ0kL1zX2cV3bN4mQ="].concat();
        assert_eq!(by_content(format!("m v1 h1:{h1}").as_bytes()), None);
        assert!(by_content(format!("m v1 h1:{h1}Qw8Er7Ty6").as_bytes()).is_some());
    }

    /// 审计 003 L3：锁文件里的校验和字段、环境模板文件名、检测代码自身和文档里拆开写的样例，都不留下。
    #[test]
    fn checksums_templates_and_detector_source_pass() {
        let sri = [
            "sha512-",
            "Gd7Xn+0p1Zr5Lq2Wm8Kc3Vt9Yb4Hs6",
            "Ja0Fe1Ug7Io2Pk3Nl5Mq8Rs9Tu0Vw1",
            "Xy2Za3Bc4De5Fg6Hi7Jk8Lm9No==",
        ]
        .concat();
        let go = ["h1:", "Zx9Q2wE3rT4yU5iO6pA7s", "D8fG9hJ0kL1zX2cV3bN4mQ="].concat();
        for body in [
            // Cargo.lock
            "[[package]]\nname = \"anyhow\"\nversion = \"1.0.86\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"b3d1d046238990b9cf5bcde22a3fb3584ee5cf65fb2765f454ed428c7a0063da\"\n".to_string(),
            // package-lock.json
            format!("    \"node_modules/x\": {{\n      \"version\": \"1.0.0\",\n      \"integrity\": \"{sri}\"\n    }}\n"),
            // yarn.lock / pnpm-lock.yaml
            format!("  integrity {sri}\n"),
            format!("    resolution: {{integrity: {sri}}}\n"),
            // go.sum
            format!("github.com/x/y v1.2.3 {go}\n"),
        ] {
            assert_eq!(by_content(body.as_bytes()), None, "{body}");
        }
        // 校验和豁免只管高熵判定，已知令牌照查
        let aws = fake("AK", "IAABCDEFGHIJKLMNOP");
        assert!(by_content(format!("integrity sha512-x {aws}").as_bytes()).is_some());
        for p in [".env.example", "app/.env.sample", ".env.template"] {
            assert_eq!(by_path(p), None, "{p}");
        }
        assert!(by_path(".env.production").is_some());
        // 模板的内容照样检查
        assert!(by_content(format!("AWS_ACCESS_KEY_ID={aws}").as_bytes()).is_some());
        for (name, body) in [
            ("secrets.rs", include_str!("secrets.rs")),
            ("sandbox.rs", include_str!("sandbox.rs")),
            (
                "02-ledger-and-continuity.md",
                include_str!("../../../docs/design/02-ledger-and-continuity.md"),
            ),
        ] {
            assert_eq!(by_content(body.as_bytes()), None, "{name}");
        }
    }
}
