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
pub(crate) fn by_content(bytes: &[u8]) -> Option<&'static str> {
    if binary_key(bytes) {
        return Some("疑似凭据（二进制密钥）");
    }
    let text = String::from_utf8_lossy(bytes);
    if private_key_block(&text) {
        return Some("疑似凭据（私钥）");
    }
    if netrc_like(&text) || text.to_ascii_lowercase().contains("aws_secret_access_key") {
        return Some("疑似凭据（口令配置）");
    }
    let mut high_entropy = false;
    for token in text.split(|c: char| !token_char(c)) {
        if known_token(token) {
            return Some("疑似凭据（令牌）");
        }
        high_entropy |= high_entropy_token(token);
    }
    high_entropy.then_some("疑似凭据（高熵长串）")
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

fn private_key_block(text: &str) -> bool {
    text.contains("PuTTY-User-Key-File-")
        || text.lines().any(|line| {
            line.find("-----BEGIN ")
                .is_some_and(|i| line[i..].contains("PRIVATE KEY"))
        })
}

/// `.netrc` 式：有 `machine` 行，也有 `password` 字段。
fn netrc_like(text: &str) -> bool {
    let mut machine = false;
    let mut password = false;
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        machine |= words.first() == Some(&"machine");
        password |= words.windows(2).any(|w| w[0] == "password");
    }
    machine && password
}

fn token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "_-+/=.".contains(c)
}

/// 常见令牌格式。
fn known_token(t: &str) -> bool {
    let tail_len = |prefix: &str, min: usize, ok: fn(char) -> bool| {
        t.strip_prefix(prefix)
            .is_some_and(|rest| rest.chars().take_while(|c| ok(*c)).count() >= min)
    };
    let alnum = |c: char| c.is_ascii_alphanumeric();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let upper_digit = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit();
    ["AKIA", "ASIA", "AGPA", "AIDA", "AROA", "ANPA"]
        .iter()
        .any(|p| tail_len(p, 16, upper_digit))
        || ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
            .iter()
            .any(|p| tail_len(p, 30, alnum))
        || tail_len("github_pat_", 20, word)
        || tail_len("glpat-", 20, word)
        || ["xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-"]
            .iter()
            .any(|p| tail_len(p, 10, word))
        || tail_len("AIza", 35, word)
        || ["sk_live_", "rk_live_"]
            .iter()
            .any(|p| tail_len(p, 16, alnum))
        || tail_len("npm_", 36, alnum)
        || tail_len("sk-", 20, word)
        || jwt(t)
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
        let gh = fake("gh", "p_0123456789abcdefghijABCDEFGHIJklmnop");
        let aws = fake("AK", "IAABCDEFGHIJKLMNOP");
        let slack = fake("xo", "xb-1234567890-abcdefghij");
        let google = fake("AI", "zaSyA0123456789abcdefghijklmnopqrstu");
        let sk = fake("sk-", "ant-api03-abcdefghijklmnopqrstuvwxyz");
        let jwt = fake(
            "eyJ",
            "hbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0In0.c2lnbmF0dXJlLXZhbHVl",
        );
        let entropy = "q8Zr2LxW0vNc7TbKe4YmHs1PjGa9DfUo";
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
            "[default]\naws_secret_access_key = x\n".to_string(),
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
}
