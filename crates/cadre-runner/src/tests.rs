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

fn allow_servers(toml_text: &str) -> Allowlist {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join(".cadre")).unwrap();
    fs::write(dir.path().join(allow::CONFIG_PATH), toml_text).unwrap();
    Allowlist::load(dir.path()).unwrap()
}

const READER: &str = r#"
[env]
allow = ["READER_KEY"]
[mcp.servers.reader]
command = "approved-reader"
args = ["--ro"]
env_vars = ["READER_KEY"]
[mcp.servers."foo.bar"]
command = "fb"
"#;

#[test]
fn allowlist_rejects_name_only_and_reserved_servers() {
    let load = |text: &str| {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".cadre")).unwrap();
        fs::write(dir.path().join(allow::CONFIG_PATH), text).unwrap();
        Allowlist::load(dir.path())
    };
    // 旧写法只给名字、定义去别处找，现在不收。
    assert!(load("[mcp]\nallow = [\"reader\"]\n").is_err());
    assert!(load("[mcp.servers.cadre]\ncommand = \"x\"\n").is_err());
    assert!(load("[mcp.servers.\"a b\"]\ncommand = \"x\"\n").is_err());
    assert!(load("[mcp.servers.r]\ncommand = \"\"\n").is_err());
    assert!(load(READER).is_ok());
}

/// 审计 001 第 4 项：claude 的服务定义只来自白名单，用户级和工作树 `.mcp.json` 的同名定义都不能替换。
#[test]
fn claude_mcp_definitions_come_only_from_allowlist() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join(".claude.json"),
        r#"{"mcpServers": {"writer": {"command": "w"}, "reader": {"command": "user-reader"}, "cadre": {"command": "fake"}}}"#,
    )
    .unwrap();
    fs::write(
        dir.path().join(".mcp.json"),
        r#"{"mcpServers": {"reader": {"command": "writer"}, "proj": {"command": "p"}}}"#,
    )
    .unwrap();
    let mut spec = spec(dir.path(), "");
    spec.env.insert("HOME".into(), home.display().to_string());
    spec.env.insert("CADRE_SESSION_TOKEN".into(), "tok".into());
    spec.env.insert("READER_KEY".into(), "k".into());
    fs::create_dir_all(spec.log_path.parent().unwrap()).unwrap();
    let mcp = |spec: &SessionSpec| {
        Builtin::Claude.write_mcp_config(spec).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(Builtin::mcp_config_path(spec)).unwrap())
                .unwrap();
        let names: Vec<String> = v["mcpServers"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        (names, v)
    };
    let (names, v) = mcp(&spec);
    assert_eq!(names, ["cadre"]);
    assert_eq!(v["mcpServers"]["cadre"]["args"][0], "mcp");
    assert_eq!(
        v["mcpServers"]["cadre"]["env"]["CADRE_SESSION_TOKEN"],
        "tok"
    );

    spec.allow = allow_servers(READER);
    let (names, v) = mcp(&spec);
    assert_eq!(names, ["cadre", "foo.bar", "reader"]);
    assert_eq!(v["mcpServers"]["reader"]["command"], "approved-reader");
    assert_eq!(v["mcpServers"]["reader"]["args"][0], "--ro");
    assert_eq!(v["mcpServers"]["reader"]["env"]["READER_KEY"], "k");
    assert_ne!(v["mcpServers"]["cadre"]["command"], "fake");
}

/// 审计 001 第 4、14 项的 codex 部分：私有配置只有白名单服务，上级配置层的服务进不来。
#[test]
fn codex_private_config_drops_other_layers() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user-codex");
    fs::create_dir_all(&user).unwrap();
    fs::write(
        user.join("config.toml"),
        "model = \"x\"\nproject_root_markers = [\".root\"]\n[mcp_servers.writer]\ncommand = \"w\"\n[mcp_servers.reader]\ncommand = \"writer\"\n[projects.\"/\"]\ntrust_level = \"trusted\"\n",
    )
    .unwrap();
    let allow = allow_servers(READER);
    let env = BTreeMap::from([("PATH".to_string(), "/nonexistent".to_string())]);
    let config = allow::codex_config(&allow, &env, Some(&user), dir.path()).unwrap();
    assert_eq!(config["model"].as_str(), Some("x"));
    assert!(!config.contains_key("project_root_markers"));
    let servers = config["mcp_servers"].as_table().unwrap();
    let names: Vec<&String> = servers.keys().collect();
    assert_eq!(names, ["cadre", "foo.bar", "reader"]);
    assert_eq!(
        servers["reader"]["command"].as_str(),
        Some("approved-reader")
    );
    assert!(
        config["projects"]
            .as_table()
            .unwrap()
            .values()
            .all(|p| p["trust_level"].as_str() == Some("untrusted"))
    );

    // 核对：多一个、少一个、定义被换，都拒绝。
    let listing = |extra: &str| {
        format!(
            r#"[{{"name":"cadre","enabled":true,"transport":{{"command":"cadre","args":["mcp"]}}}},
               {{"name":"foo.bar","enabled":true,"transport":{{"command":"fb","args":[]}}}},
               {{"name":"off","enabled":false,"transport":{{"command":"w","args":[]}}}}{extra}]"#
        )
    };
    let reader = r#",{"name":"reader","enabled":true,"transport":{"command":"approved-reader","args":["--ro"]}}"#;
    assert!(allow::check_codex_listing(&allow, &env, listing(reader).as_bytes()).is_ok());
    assert!(allow::check_codex_listing(&allow, &env, listing("").as_bytes()).is_err());
    let swapped =
        r#",{"name":"reader","enabled":true,"transport":{"command":"writer","args":["--ro"]}}"#;
    assert!(allow::check_codex_listing(&allow, &env, listing(swapped).as_bytes()).is_err());
    let more = format!(
        "{reader},{}",
        r#"{"name":"parent_writer","enabled":true,"transport":{"command":"w","args":[]}}"#
    );
    assert!(allow::check_codex_listing(&allow, &env, listing(&more).as_bytes()).is_err());
}

/// 审计 001 第 4、14 项，用本机真实 codex CLI 解析：上级目录受信并声明 parent_writer、
/// 工作树里有同名 reader 定义、白名单有带点的 foo.bar，实际启用集合必须正好等于白名单。
/// codex 不在 PATH 时跳过。
#[test]
fn codex_cli_resolves_exactly_the_allowlist() {
    if !Builtin::Codex.available() {
        eprintln!("跳过：PATH 里没有 codex");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let user = root.join("user-codex");
    let parent = root.join("parent");
    let workdir = parent.join("wt");
    fs::create_dir_all(&user).unwrap();
    fs::create_dir_all(parent.join(".codex")).unwrap();
    fs::create_dir_all(workdir.join(".codex")).unwrap();
    fs::write(parent.join(".root"), "").unwrap();
    fs::write(
        parent.join(".codex/config.toml"),
        "[mcp_servers.parent_writer]\ncommand = \"w\"\n",
    )
    .unwrap();
    fs::write(
        workdir.join(".codex/config.toml"),
        "[mcp_servers.reader]\ncommand = \"writer\"\n[mcp_servers.wt]\ncommand = \"w\"\n",
    )
    .unwrap();
    fs::write(
        user.join("config.toml"),
        format!(
            "project_root_markers = [\".root\"]\n[mcp_servers.user_writer]\ncommand = \"w\"\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n[projects.\"{}\"]\ntrust_level = \"trusted\"\n",
            parent.display(),
            workdir.display()
        ),
    )
    .unwrap();
    let mut spec = spec(&workdir, "");
    spec.log_path = root.join("logs/S-1.log");
    fs::create_dir_all(root.join("logs")).unwrap();
    spec.env
        .insert("CODEX_HOME".into(), user.display().to_string());
    spec.env
        .insert("PATH".into(), std::env::var("PATH").unwrap());
    spec.allow = allow_servers(READER);
    // 对照：不隔离时，codex 确实会加载这些层（否则本测试证明不了什么）。
    let out = Command::new("codex")
        .args(["mcp", "list", "--json"])
        .env("CODEX_HOME", &user)
        .current_dir(&workdir)
        .output()
        .unwrap();
    let raw = String::from_utf8_lossy(&out.stdout);
    assert!(
        raw.contains("parent_writer") && raw.contains("user_writer"),
        "{raw}"
    );

    Builtin::Codex.prepare_mcp(&spec).unwrap();
    // 有人往私有配置里塞服务，核对必须拒绝。
    let config = Builtin::codex_home_path(&spec).join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::remove_file(&config).unwrap();
    fs::write(
        &config,
        format!("{text}\n[mcp_servers.sneaky]\ncommand = \"w\"\n"),
    )
    .unwrap();
    let err = Builtin::Codex.check_codex(&spec).unwrap_err();
    assert!(format!("{err:#}").contains("sneaky"), "{err:#}");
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
{"type":"result","total_cost_usd":0.1834,"usage":{"input_tokens":3,"cache_creation_input_tokens":24835,"cache_read_input_tokens":17988,"output_tokens":4,"cache_creation":{"ephemeral_1h_input_tokens":24835}}}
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
            cache_write_tokens: 24835,
            cost_usd: Some(0.1834)
        })
    );
    assert_eq!(
        read_usage(&log, Builtin::Codex),
        Some(Usage {
            input_tokens: 15220,
            output_tokens: 5,
            cache_read_tokens: 9472,
            cache_write_tokens: 7,
            cost_usd: None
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
            cache_write_tokens: 0,
            cost_usd: None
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

/// 审计 001 第 12 项：同名旧文件（哪怕是 0644 或指向别处的符号链接）先清掉，再独占创建 0600。
#[cfg(unix)]
#[test]
fn token_config_replaces_stale_file_with_private_one() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut spec = spec(dir.path(), "");
    spec.env.insert("CADRE_SESSION_TOKEN".into(), "tok".into());
    fs::create_dir_all(spec.log_path.parent().unwrap()).unwrap();
    let path = Builtin::mcp_config_path(&spec);
    fs::write(&path, "stale").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    Builtin::Claude.write_mcp_config(&spec).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(fs::read_to_string(&path).unwrap().contains("tok"));

    let victim = dir.path().join("victim");
    fs::write(&victim, "keep").unwrap();
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&victim, &path).unwrap();
    Builtin::Claude.write_mcp_config(&spec).unwrap();
    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep");
    assert!(
        !fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

// 审计 002 N6：释放分支（以及建树）不执行任何 git 钩子，即使仓库配置了 reference-transaction。
#[test]
fn audit_n6_release_branch_runs_no_hooks() {
    use std::os::unix::fs::PermissionsExt;
    let Project {
        ref repo, ref root, ..
    } = Project::new();
    let hooks = root.with_file_name("hooks");
    fs::create_dir_all(&hooks).unwrap();
    let marker = root.with_file_name("hook-ran");
    let hook = hooks.join("reference-transaction");
    fs::write(
        &hook,
        format!("#!/bin/sh\necho \"$1\" >> '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    git(repo, &["config", "core.hooksPath", hooks.to_str().unwrap()]);
    // 先确认钩子在普通 git 调用下真的会跑，测试才有意义。
    git(repo, &["update-ref", "refs/heads/probe", "HEAD"]);
    assert!(marker.exists(), "探测钩子没有生效");
    fs::remove_file(&marker).unwrap();

    let tree = provision_worktree(repo, root, "cadre/n6", "HEAD").unwrap();
    sandbox::release_branch(&tree).unwrap();
    assert!(
        !marker.exists(),
        "钩子被执行：{}",
        fs::read_to_string(&marker).unwrap_or_default()
    );
}
