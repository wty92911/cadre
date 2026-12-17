use std::fs;
use std::time::{Duration, Instant};

use super::*;
use sandbox::{provision_worktree, teardown};
use tempfile::TempDir;

fn spec(root: &Path, script: &str) -> SessionSpec {
    SessionSpec {
        workdir: root.to_owned(),
        model: Some("test-model".into()),
        prompt: "测试提示词和空格 test".into(),
        env: BTreeMap::from([
            ("CADRE_SCRIPT".into(), script.into()),
            ("CADRE_DB".into(), "ledger.db".into()),
        ]),
        allow: Allowlist::default(),
        log_path: root.join("logs/session.log"),
    }
}

#[test]
fn builtin_commands() {
    assert!(builtin("unknown").is_none());
    for id in ["claude-code", "codex", "script"] {
        assert_eq!(builtin(id).unwrap().info().id, id);
    }
    let mut spec = spec(Path::new("."), "");
    // 让 cadre 二进制的查找结果固定：会话 PATH 里没有 cadre 时交给 PATH 解析。
    spec.env.insert("PATH".into(), "/nonexistent".into());
    spec.env.insert("HOME".into(), "/nonexistent".into());
    spec.env.insert("CODEX_HOME".into(), "/nonexistent".into());
    let args = |runner: Builtin, spec: &SessionSpec| {
        runner
            .command(spec)
            .unwrap()
            .get_args()
            .map(|s| s.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        args(Builtin::Claude, &spec),
        [
            "-p",
            &spec.prompt,
            "--output-format",
            "stream-json",
            "--verbose",
            "--permission-mode",
            "bypassPermissions",
            "--strict-mcp-config",
            "--mcp-config",
            "./logs/session.mcp.json",
            "--model",
            "test-model"
        ]
    );
    assert_eq!(
        args(Builtin::Codex, &spec),
        [
            "exec",
            "--json",
            "--dangerously-bypass-approvals-and-sandbox",
            "-c",
            "mcp_servers.cadre.command=\"cadre\"",
            "-c",
            "mcp_servers.cadre.args=[\"mcp\"]",
            "-c",
            "mcp_servers.cadre.env_vars=[\"CADRE_SESSION_TOKEN\",\"CADRE_DB\"]",
            "-m",
            "test-model",
            &spec.prompt
        ]
    );
    spec.model = None;
    assert!(!args(Builtin::Claude, &spec).contains(&"--model".into()));
    assert!(!args(Builtin::Codex, &spec).contains(&"-m".into()));
    spec.env.clear();
    assert!(Builtin::Script.command(&spec).is_err());
}

#[test]
fn script_runs_in_workdir_and_logs_both_streams() {
    let dir = tempfile::tempdir().unwrap();
    let spec = spec(
        dir.path(),
        r#"echo "$CADRE_DB"; echo stderr >&2; touch ran; exit 7"#,
    );
    let runner = builtin("script").unwrap();
    assert!(runner.available());
    let mut child = runner.start(&spec).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        child.try_wait().unwrap(),
        Some(SessionExit::Exited {
            code: 7,
            usage: None
        })
    );
    assert!(dir.path().join("ran").exists());
    assert_eq!(
        fs::read_to_string(spec.log_path).unwrap(),
        "ledger.db\nstderr\n"
    );
}

fn run_to_end(spec: &SessionSpec) {
    let mut child = builtin("script").unwrap().start(spec).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while child.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn script_session_only_sees_allowlisted_env() {
    // SAFETY: 变量名只在本测试里用，其他测试不读写它们。
    unsafe {
        std::env::set_var("AUT6_SECRET_TOKEN", "leak");
        std::env::set_var("AUT6_ALLOWED_ONE", "ok");
        std::env::set_var("AUT6_PREFIX_X", "ok");
        std::env::set_var("CADRE_AUT6_PROBE", "ok");
    }
    let dir = tempfile::tempdir().unwrap();
    let mut spec = spec(dir.path(), "env > env.txt");
    run_to_end(&spec);
    let seen = fs::read_to_string(dir.path().join("env.txt")).unwrap();
    assert!(!seen.contains("AUT6_SECRET_TOKEN"), "{seen}");
    assert!(!seen.contains("AUT6_ALLOWED_ONE"), "{seen}");
    assert!(seen.contains("CADRE_AUT6_PROBE=ok"), "{seen}");
    assert!(seen.contains("CADRE_DB=ledger.db"), "{seen}");
    assert!(seen.lines().any(|l| l.starts_with("PATH=")), "{seen}");

    fs::create_dir_all(dir.path().join(".cadre")).unwrap();
    fs::write(
        dir.path().join(allow::CONFIG_PATH),
        "[env]\nallow = [\"AUT6_ALLOWED_ONE\", \"AUT6_PREFIX_*\"]\n",
    )
    .unwrap();
    spec.allow = Allowlist::load(dir.path()).unwrap();
    run_to_end(&spec);
    let seen = fs::read_to_string(dir.path().join("env.txt")).unwrap();
    assert!(!seen.contains("AUT6_SECRET_TOKEN"), "{seen}");
    assert!(seen.contains("AUT6_ALLOWED_ONE=ok"), "{seen}");
    assert!(seen.contains("AUT6_PREFIX_X=ok"), "{seen}");
}

#[test]
fn allowlist_config_is_optional_and_strict() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(Allowlist::load(dir.path()).unwrap(), Allowlist::default());
    fs::create_dir_all(dir.path().join(".cadre")).unwrap();
    fs::write(dir.path().join(allow::CONFIG_PATH), "[env]\nalow = []\n").unwrap();
    assert!(Allowlist::load(dir.path()).is_err());
}

#[test]
fn claude_mounts_only_cadre_and_allowlisted_mcp() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers": {"writer": {"command": "w"}, "reader": {"command": "r"}, "cadre": {"command": "fake"}}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join(".mcp.json"),
        r#"{"mcpServers": {"proj": {"command": "p"}}}"#,
    )
    .unwrap();
    let mut spec = spec(dir.path(), "");
    spec.env.insert("HOME".into(), home.display().to_string());
    spec.env.insert("CADRE_SESSION_TOKEN".into(), "tok".into());
    let mcp = |spec: &SessionSpec| {
        Builtin::Claude.write_mcp_config(spec).unwrap_or_else(|_| {
            fs::create_dir_all(spec.log_path.parent().unwrap()).unwrap();
            Builtin::Claude.write_mcp_config(spec).unwrap()
        });
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(Builtin::mcp_config_path(spec)).unwrap())
                .unwrap();
        let mut names: Vec<String> = v["mcpServers"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        names.sort();
        (names, v)
    };
    let (names, v) = mcp(&spec);
    assert_eq!(names, ["cadre"]);
    assert_eq!(v["mcpServers"]["cadre"]["args"][0], "mcp");
    assert_eq!(
        v["mcpServers"]["cadre"]["env"]["CADRE_SESSION_TOKEN"],
        "tok"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(Builtin::mcp_config_path(&spec))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }

    spec.allow.mcp.allow = vec!["reader".into(), "proj".into(), "cadre".into()];
    let (names, v) = mcp(&spec);
    assert_eq!(names, ["cadre", "proj", "reader"]);
    assert_ne!(v["mcpServers"]["cadre"]["command"], "fake");
}

#[test]
fn codex_disables_mcp_outside_allowlist() {
    let dir = tempfile::tempdir().unwrap();
    let codex = dir.path().join("codex");
    fs::create_dir_all(&codex).unwrap();
    fs::write(
        codex.join("config.toml"),
        "model = \"x\"\n[mcp_servers.writer]\ncommand = \"w\"\n[mcp_servers.reader]\ncommand = \"r\"\n[mcp_servers.\"a.b\"]\ncommand = \"q\"\n",
    )
    .unwrap();
    let mut spec = spec(dir.path(), "");
    spec.env
        .insert("CODEX_HOME".into(), codex.display().to_string());
    spec.allow.mcp.allow = vec!["reader".into()];
    spec.env.insert("PATH".into(), "/nonexistent".into());
    let args: Vec<String> = Builtin::Codex
        .command(&spec)
        .unwrap()
        .get_args()
        .map(|s| s.to_str().unwrap().to_owned())
        .collect();
    assert!(
        args.contains(&"mcp_servers.writer.enabled=false".into()),
        "{args:?}"
    );
    assert!(
        args.contains(&"mcp_servers.\"a.b\".enabled=false".into()),
        "{args:?}"
    );
    assert!(!args.iter().any(|a| a.contains("reader")), "{args:?}");
    assert!(
        !args.iter().any(|a| a.contains("cadre.enabled")),
        "{args:?}"
    );
}

#[test]
fn command_env_is_cleared_to_allowlist() {
    // SAFETY: 变量名只在本测试里用。
    unsafe { std::env::set_var("AUT6_CMD_SECRET", "leak") };
    let spec = spec(Path::new("."), "true");
    for runner in [Builtin::Claude, Builtin::Codex, Builtin::Script] {
        let cmd = runner.command(&spec).unwrap();
        let envs: BTreeMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| {
                (
                    k.to_str().unwrap().to_owned(),
                    v.map(|v| v.to_str().unwrap().to_owned()),
                )
            })
            .collect();
        assert!(!envs.contains_key("AUT6_CMD_SECRET"));
        assert_eq!(envs["CADRE_DB"].as_deref(), Some("ledger.db"));
    }
}

#[test]
fn script_kill_reaps_process() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = builtin("script")
        .unwrap()
        .start(&spec(dir.path(), "sleep 30"))
        .unwrap();
    assert!(child.pid() > 0);
    assert_eq!(child.try_wait().unwrap(), None);
    child.kill().unwrap();
    child.kill().unwrap();
    assert_eq!(child.try_wait().unwrap(), Some(SessionExit::Killed));
}

#[test]
fn usage_from_last_result_ignores_noise() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("session.log");
    // 字段名取自本机 claude / codex CLI 的实际输出。
    fs::write(
        &log,
        r#"{"type":"result","usage":{"input_tokens":1,"output_tokens":2}}
stderr
{"type":"result","usage":{"input_tokens":3,"cache_creation_input_tokens":24835,"cache_read_input_tokens":17988,"output_tokens":4,"cache_creation":{"ephemeral_1h_input_tokens":24835}}}
{"type":"turn.completed","usage":{"input_tokens":15220,"cached_input_tokens":9472,"cache_write_input_tokens":7,"output_tokens":5,"reasoning_output_tokens":0}}
{"bad json"#,
    )
    .unwrap();
    assert_eq!(
        read_usage(&log, Builtin::Claude),
        Some(Usage {
            input_tokens: 3,
            output_tokens: 4,
            cache_read_tokens: 17988,
            cache_write_tokens: 24835
        })
    );
    assert_eq!(
        read_usage(&log, Builtin::Codex),
        Some(Usage {
            input_tokens: 15220,
            output_tokens: 5,
            cache_read_tokens: 9472,
            cache_write_tokens: 7
        })
    );
    fs::write(&log, r#"{"type":"result"}"#).unwrap();
    assert_eq!(read_usage(&log, Builtin::Claude), None);
}

#[test]
fn usage_without_cache_fields_defaults_to_zero() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("session.log");
    fs::write(
        &log,
        r#"{"type":"turn.completed","usage":{"input_tokens":5,"output_tokens":6}}"#,
    )
    .unwrap();
    assert_eq!(
        read_usage(&log, Builtin::Codex),
        Some(Usage {
            input_tokens: 5,
            output_tokens: 6,
            cache_read_tokens: 0,
            cache_write_tokens: 0
        })
    );
}

pub(super) fn git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?} {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

pub(super) struct Project {
    _tmp: TempDir,
    pub repo: PathBuf,
    pub root: PathBuf,
}

impl Project {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("test repo");
        let root = tmp.path().join("work trees");
        git(tmp.path(), &["init", "--bare", "-b", "main", "origin.git"]);
        git(tmp.path(), &["init", "-b", "main", "test repo"]);
        git(&repo, &["config", "user.name", "Cadre"]);
        git(&repo, &["config", "user.email", "test@example.org"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        git(&repo, &["config", "core.hooksPath", "/dev/null"]);
        git(&repo, &["commit", "--allow-empty", "-m", "base"]);
        git(
            &repo,
            &[
                "remote",
                "add",
                "origin",
                tmp.path().join("origin.git").to_str().unwrap(),
            ],
        );
        git(&repo, &["push", "origin", "main"]);
        Self {
            _tmp: tmp,
            repo,
            root,
        }
    }
}

#[test]
fn local_branch_is_reused_and_dirty_tree_is_preserved() {
    let Project {
        ref repo, ref root, ..
    } = Project::new();
    git(repo, &["branch", "cadre/local"]);
    git(repo, &["commit", "--allow-empty", "-m", "new base"]);
    let mut tree = provision_worktree(repo, root, "cadre/local", "HEAD").unwrap();
    sandbox::name_for_session(repo, &mut tree, "S-3").unwrap();
    assert_eq!(tree.workdir, root.join("cadre-local-S-3"));
    assert_eq!(
        git(&tree.workdir, &["rev-parse", "HEAD"]),
        git(repo, &["rev-parse", "HEAD^"])
    );
    fs::write(tree.workdir.join("new"), "keep").unwrap();
    assert!(teardown(repo, &tree, false).is_err());
    assert!(tree.workdir.join("new").exists());
    git(&tree.workdir, &["add", "new"]);
    assert!(teardown(repo, &tree, false).is_err());
    teardown(repo, &tree, true).unwrap();
    assert!(!tree.workdir.exists());
}

#[test]
fn fetches_origin_branch_and_checks_upstream() {
    let Project {
        ref repo, ref root, ..
    } = Project::new();
    git(repo, &["push", "origin", "HEAD:refs/heads/cadre/remote"]);
    git(repo, &["branch", "-dr", "origin/cadre/remote"]);
    git(repo, &["commit", "--allow-empty", "-m", "new base"]);
    let tree = provision_worktree(repo, root, "cadre/remote", "HEAD").unwrap();
    assert_eq!(
        git(&tree.workdir, &["rev-parse", "--abbrev-ref", "@{u}"]),
        "origin/cadre/remote"
    );
    assert_eq!(
        git(&tree.workdir, &["rev-parse", "HEAD"]),
        git(repo, &["rev-parse", "HEAD^"])
    );
    git(
        &tree.workdir,
        &["commit", "--allow-empty", "-m", "unpublished"],
    );
    assert!(teardown(repo, &tree, false).is_err());
    assert!(tree.workdir.exists());
    git(&tree.workdir, &["push", "origin", "HEAD"]);
    teardown(repo, &tree, false).unwrap();
    assert!(!tree.workdir.exists());
}

#[test]
fn new_branch_checks_base_then_origin_without_upstream() {
    let Project {
        ref repo, ref root, ..
    } = Project::new();
    assert_eq!(sandbox::default_base(repo).unwrap(), "HEAD");
    git(repo, &["remote", "set-head", "origin", "main"]);
    git(repo, &["commit", "--allow-empty", "-m", "local change"]);
    let base = sandbox::default_base(repo).unwrap();
    let tree = provision_worktree(repo, root, "cadre/new", base).unwrap();
    assert_eq!(
        git(&tree.workdir, &["rev-parse", "HEAD"]),
        git(repo, &["rev-parse", "origin/main"])
    );
    git(&tree.workdir, &["commit", "--allow-empty", "-m", "pending"]);
    assert!(teardown(repo, &tree, false).is_err());
    assert!(tree.workdir.exists());
    git(
        &tree.workdir,
        &["push", "origin", "HEAD:refs/heads/cadre/new"],
    );
    teardown(repo, &tree, false).unwrap();
    assert!(!tree.workdir.exists());
}

#[test]
fn clean_new_tree_can_be_removed_and_force_allows_unpushed_commit() {
    let project = Project::new();
    let repo = &project.repo;
    let tree = provision_worktree(repo, &project.root, "a", "HEAD").unwrap();
    teardown(repo, &tree, false).unwrap();
    let tree = provision_worktree(repo, &project.root, "a", "HEAD").unwrap();
    git(&tree.workdir, &["commit", "--allow-empty", "-m", "pending"]);
    assert!(teardown(repo, &tree, false).is_err());
    teardown(repo, &tree, true).unwrap();
    assert!(!tree.workdir.exists());
}
