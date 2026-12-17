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
