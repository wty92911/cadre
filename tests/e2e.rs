//! 端到端真实 Git 仓库测试：
//! 验证三分支并行无冲突合并、实时越界与重叠预警、去 `.cadre/` 代码树指纹证据、
//! 改文档不失效 / 改代码即失效、任务书编译、HTML 视图与收尾归档。

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_cadre");

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args([
            "-c",
            "user.name=tester",
            "-c",
            "user.email=tester@example.com",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} 失败：{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn cadre(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = Command::new(BIN)
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run cadre");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn init_repo() -> (TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(repo.join("src/alpha")).unwrap();
    std::fs::create_dir_all(repo.join("src/beta")).unwrap();
    std::fs::create_dir_all(repo.join("src/gamma")).unwrap();
    std::fs::write(repo.join("src/alpha/mod.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(repo.join("src/beta/mod.rs"), "pub fn b() {}\n").unwrap();
    std::fs::write(repo.join("src/gamma/mod.rs"), "pub fn g() {}\n").unwrap();
    git(&repo, &["init", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-m", "init"]);
    (tmp, repo)
}

fn write_three_slice_plan(repo: &Path) {
    std::fs::create_dir_all(repo.join(".cadre/work/demo/slices")).unwrap();
    std::fs::write(
        repo.join(".cadre/config.toml"),
        r#"base = "main"
branch_prefix = "cadre"
verify = "true"
hotspots = ["src/alpha/mod.rs"]
ignore = ["Cargo.lock"]
verify_paths = ["tests/"]
"#,
    )
    .unwrap();
    std::fs::write(
        repo.join(".cadre/work/demo/plan.md"),
        r#"+++
title = "三切片并行演示"
base = "main"
verify = "true"

[[slice]]
id = "alpha"
title = "Alpha 模块"
writes = ["src/alpha/"]
risk = "重复写入"
verify = "true"

[[slice]]
id = "beta"
title = "Beta 模块"
writes = ["src/beta/"]
risk = "空筛选错乱"
verify = "true"

[[slice]]
id = "gamma"
title = "Gamma 模块"
writes = ["src/gamma/"]
needs = ["alpha"]
risk = "依赖接口不匹配"
verify = "true"
+++

## 要达到什么
并行完成三个模块并零冲突合入主干。

## 不做什么
不动共享基础设施。

## 已定的事
每个切片在自己的分支上提交代码与证据。
"#,
    )
    .unwrap();
    git(repo, &["add", ".cadre"]);
    git(repo, &["commit", "-m", "add demo plan"]);
}

#[test]
fn plan_check_rejects_overlap_and_cycle() {
    let (_tmp, repo) = init_repo();
    std::fs::create_dir_all(repo.join(".cadre/work/bad/slices")).unwrap();
    std::fs::write(
        repo.join(".cadre/work/bad/plan.md"),
        r#"+++
title = "重叠且成环"
base = "main"
verify = "true"

[[slice]]
id = "a"
writes = ["src/alpha/"]
needs = ["b"]
risk = "r1"

[[slice]]
id = "b"
writes = ["src/alpha/mod.rs"]
needs = ["a"]
risk = "r2"
+++
"#,
    )
    .unwrap();
    let (code, out, _) = cadre(&repo, &["plan", "--check", "bad"]);
    assert_eq!(code, 1, "{out}");
    assert!(out.contains("环"), "{out}");
}

#[test]
fn three_parallel_worktrees_merge_without_conflict_and_detect_drift() {
    let (tmp, repo) = init_repo();
    write_three_slice_plan(&repo);

    // 1. 计划校验通过 + 热点扫描运行正常 + 任务书含并行禁区
    let (code, out, err) = cadre(&repo, &["plan", "--check", "demo"]);
    assert_eq!(code, 0, "out={out} err={err}");
    let (code, scan_out, _) = cadre(&repo, &["plan", "--scan"]);
    assert_eq!(code, 0, "{scan_out}");
    let (code, brief_out, _) = cadre(&repo, &["brief", "alpha", "--work", "demo"]);
    assert_eq!(code, 0, "{brief_out}");
    assert!(brief_out.contains("并行禁区"), "{brief_out}");
    assert!(brief_out.contains("`beta`"), "{brief_out}");
    assert!(brief_out.contains("cadre done alpha"), "{brief_out}");

    // 2. 创建三个独立 worktree 并行开发
    let wt_a = tmp.path().join("wt-alpha");
    let wt_b = tmp.path().join("wt-beta");
    let wt_g = tmp.path().join("wt-gamma");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cadre/demo/alpha",
            wt_a.to_str().unwrap(),
            "main",
        ],
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cadre/demo/beta",
            wt_b.to_str().unwrap(),
            "main",
        ],
    );
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cadre/demo/gamma",
            wt_g.to_str().unwrap(),
            "main",
        ],
    );

    // alpha 合法改动 + done
    std::fs::write(wt_a.join("src/alpha/mod.rs"), "pub fn a() -> u32 { 1 }\n").unwrap();
    git(&wt_a, &["add", "src/alpha/mod.rs"]);
    git(&wt_a, &["commit", "-m", "alpha impl"]);
    let (code, done_a, err) = cadre(&wt_a, &["done", "alpha", "--summary", "实现 alpha 返回 1"]);
    assert_eq!(code, 0, "out={done_a} err={err}");
    git(&wt_a, &["add", ".cadre"]);
    git(&wt_a, &["commit", "-m", "cadre: alpha done"]);

    // 只改 .cadre/ 交接文档后重新提交，alpha 证据指纹仍有效 → 状态仍是 ready（待集成）
    std::fs::write(
        wt_a.join(".cadre/work/demo/slices/alpha.md"),
        "# 补充交接\n\n## 结果\n已补充说明。\n",
    )
    .unwrap();
    git(&wt_a, &["add", ".cadre"]);
    git(&wt_a, &["commit", "-m", "update handoff doc only"]);

    // beta 故意越界修改 src/alpha/mod.rs（与 alpha 重叠！）并在 worktree 保持未提交
    std::fs::write(wt_b.join("src/beta/mod.rs"), "pub fn b() -> u32 { 2 }\n").unwrap();
    std::fs::write(wt_b.join("src/alpha/mod.rs"), "// 越界修改\n").unwrap();

    // gamma 先做完一次 done，随后再改一行代码 → 状态必须自动变成 needs_reverify（需重验）
    std::fs::write(wt_g.join("src/gamma/mod.rs"), "pub fn g() -> u32 { 3 }\n").unwrap();
    git(&wt_g, &["add", "src/gamma/mod.rs"]);
    git(&wt_g, &["commit", "-m", "gamma v1"]);
    let (code, _, _) = cadre(&wt_g, &["done", "gamma"]);
    assert_eq!(code, 0);
    git(&wt_g, &["add", ".cadre"]);
    git(&wt_g, &["commit", "-m", "cadre: gamma v1 done"]);
    std::fs::write(wt_g.join("src/gamma/mod.rs"), "pub fn g() -> u32 { 4 }\n").unwrap();
    git(&wt_g, &["add", "src/gamma/mod.rs"]);
    git(&wt_g, &["commit", "-m", "gamma v2 code drift"]);

    // 3. 在主仓库跑 cadre status --json 验证实时对账雷达
    let (code, st_json, err) = cadre(&repo, &["--json", "status", "demo"]);
    assert_eq!(code, 0, "err={err}");
    let v: Value = serde_json::from_str(&st_json).unwrap();
    let work = &v["works"][0];
    let slices = work["slices"].as_array().unwrap();
    let by_id = |id: &str| slices.iter().find(|s| s["id"] == id).unwrap();

    assert_eq!(
        by_id("alpha")["state"],
        "ready",
        "只改交接文档不应让证据失效"
    );
    assert_eq!(by_id("beta")["state"], "active");
    assert!(
        by_id("beta")["out_of_scope"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "src/alpha/mod.rs"),
        "必须实时检测到 worktree 里的越界改动：{work}"
    );
    assert!(
        work["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["scope"] == "beta" && a["message"].as_str().unwrap().contains("alpha")),
        "必须预警 beta 与 alpha 写入重叠：{work}"
    );
    assert_eq!(
        by_id("gamma")["state"],
        "needs_reverify",
        "代码变更后证据指纹必须立刻失效"
    );

    // 4. 顺手测单文件 HTML 输出
    let html_file = tmp.path().join("status.html");
    let (code, _, err) = cadre(&repo, &["status", "--html", html_file.to_str().unwrap()]);
    assert_eq!(code, 0, "err={err}");
    let html_text = std::fs::read_to_string(&html_file).unwrap();
    assert!(html_text.contains("越界修改"));

    // 5. 收回 beta 越界改动，三路分支各自 done 并合并到 main，验证零合并冲突
    git(&wt_b, &["checkout", "--", "src/alpha/mod.rs"]);
    git(&wt_b, &["add", "src/beta/mod.rs"]);
    git(&wt_b, &["commit", "-m", "beta clean"]);
    assert_eq!(cadre(&wt_b, &["done", "beta"]).0, 0);
    git(&wt_b, &["add", ".cadre"]);
    git(&wt_b, &["commit", "-m", "cadre: beta done"]);

    assert_eq!(cadre(&wt_g, &["done", "gamma"]).0, 0);
    git(&wt_g, &["add", ".cadre"]);
    git(&wt_g, &["commit", "-m", "cadre: gamma v2 done"]);

    // 依次合并三个并行分支，验证零冲突
    git(
        &repo,
        &["merge", "--no-ff", "cadre/demo/alpha", "-m", "merge alpha"],
    );
    git(
        &repo,
        &["merge", "--no-ff", "cadre/demo/beta", "-m", "merge beta"],
    );
    git(
        &repo,
        &["merge", "--no-ff", "cadre/demo/gamma", "-m", "merge gamma"],
    );

    // 合并后未跑整体验收时应有 main 提醒
    let (_, st_after_merge, _) = cadre(&repo, &["--json", "status", "demo"]);
    let v2: Value = serde_json::from_str(&st_after_merge).unwrap();
    assert!(
        v2["works"][0]["alerts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["scope"] == "main"),
        "合并后未整体验收应提醒 main"
    );

    // 跑一次主干整体验收，然后 close 归档
    let (code, _, err) = cadre(&repo, &["done", "--main", "--work", "demo"]);
    assert_eq!(code, 0, "err={err}");
    git(&repo, &["add", ".cadre"]);
    git(&repo, &["commit", "-m", "cadre: main verified"]);

    let (code, close_out, err) = cadre(&repo, &["close", "demo"]);
    assert_eq!(code, 0, "out={close_out} err={err}");
    assert!(repo.join(".cadre/archive/demo.md").exists());
    assert!(!repo.join(".cadre/work/demo").exists());
}

#[test]
fn plan_check_enforces_hotspots_and_allows_serial_overlap() {
    let (_tmp, repo) = init_repo();
    std::fs::create_dir_all(repo.join(".cadre/work/hot/slices")).unwrap();
    std::fs::write(
        repo.join(".cadre/config.toml"),
        "base = \"main\"\nhotspots = [\"src/alpha/mod.rs\"]\n",
    )
    .unwrap();
    // 两个并行切片同时覆盖热点目录 → 必须报错
    std::fs::write(
        repo.join(".cadre/work/hot/plan.md"),
        r#"+++
title = "热点冲突"
base = "main"
verify = "true"

[[slice]]
id = "s1"
writes = ["src/alpha/"]
risk = "r1"

[[slice]]
id = "s2"
writes = ["src/alpha/mod.rs"]
risk = "r2"
+++
"#,
    )
    .unwrap();
    let (code, out, _) = cadre(&repo, &["plan", "--check", "hot"]);
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("热点文件") || out.contains("写入路径重叠"),
        "{out}"
    );

    // 加上串行依赖 `needs = ["s1"]` 后，允许先后修改同一路径 → 校验通过
    std::fs::write(
        repo.join(".cadre/work/hot/plan.md"),
        r#"+++
title = "串行共享热点"
base = "main"
verify = "true"

[[slice]]
id = "s1"
writes = ["src/alpha/"]
risk = "r1"

[[slice]]
id = "s2"
writes = ["src/alpha/mod.rs"]
needs = ["s1"]
risk = "r2"
+++
"#,
    )
    .unwrap();
    let (code, out, err) = cadre(&repo, &["plan", "--check", "hot"]);
    assert_eq!(code, 0, "out={out} err={err}");
}

#[test]
fn plan_scan_skips_deleted_and_status_aggregates_repos() {
    let (_tmp1, repo1) = init_repo();
    let (_tmp2, repo2) = init_repo();

    // 在 repo1 删除一个历史改过的文件，确认 plan --scan 不再将其列为热点
    std::fs::write(repo1.join("src/alpha/temp.rs"), "pub fn t() {}\n").unwrap();
    git(&repo1, &["add", "."]);
    git(&repo1, &["commit", "-m", "add temp"]);
    std::fs::remove_file(repo1.join("src/alpha/temp.rs")).unwrap();
    git(&repo1, &["add", "-A"]);
    git(&repo1, &["commit", "-m", "delete temp"]);

    let (code, scan_json, err) = cadre(&repo1, &["--json", "plan", "--scan"]);
    assert_eq!(code, 0, "err={err}");
    assert!(
        !scan_json.contains("temp.rs"),
        "已删文件不应进热点：{scan_json}"
    );

    // 两个仓库各建一个计划，用 `--repos` 一次汇总
    assert_eq!(cadre(&repo1, &["plan", "--init", "w1"]).0, 0);
    assert_eq!(cadre(&repo2, &["plan", "--init", "w2"]).0, 0);
    let (code, multi_json, err) = cadre(
        &repo1,
        &[
            "--json",
            "status",
            "--repos",
            repo1.to_str().unwrap(),
            repo2.to_str().unwrap(),
        ],
    );
    assert_eq!(code, 0, "err={err}");
    let v: Value = serde_json::from_str(&multi_json).unwrap();
    let slugs: Vec<&str> = v["works"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|w| w["slug"].as_str())
        .collect();
    assert_eq!(slugs, vec!["w1", "w2"]);
}
