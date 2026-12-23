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

#[test]
fn dispatch_waves_for_lead_handoff_preserve_and_review_invalidation() {
    let (tmp, repo) = init_repo();
    std::fs::create_dir_all(repo.join(".cadre/work/org/slices")).unwrap();
    std::fs::write(
        repo.join(".cadre/config.toml"),
        "base = \"main\"\nbranch_prefix = \"cadre\"\nverify = \"true\"\n",
    )
    .unwrap();
    std::fs::write(
        repo.join(".cadre/work/org/plan.md"),
        r#"+++
title = "分波派工与独立复核"
base = "main"
verify = "true"

[[slice]]
id = "core"
title = "核心数据"
writes = ["src/alpha/"]
tier = "heavy"
review = true
risk = "并发状态错乱"

[[slice]]
id = "ui"
title = "界面层"
writes = ["src/beta/"]
tier = "fast"
needs = ["core"]
risk = "字段对齐"
+++

## 要达到什么
分两波推进，核心切片走跨模型复核。
"#,
    )
    .unwrap();
    git(&repo, &["add", ".cadre"]);
    git(&repo, &["commit", "-m", "add org plan"]);

    // 1. 初始状态：依赖未集成的 ui 不可派，只有 core 可派
    let (_, st0, _) = cadre(&repo, &["--json", "status", "org"]);
    let v0: Value = serde_json::from_str(&st0).unwrap();
    let disp0: Vec<&str> = v0["works"][0]["dispatchable"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["slice"].as_str())
        .collect();
    assert_eq!(disp0, vec!["core"], "ui 依赖未集成，不应进入本波可派：{v0}");

    // 2. 已建分支但尚未有提交的 core 不应重复出现在本波可派
    let wt_core = tmp.path().join("wt-core");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "cadre/org/core",
            wt_core.to_str().unwrap(),
            "main",
        ],
    );
    let (_, st1, _) = cadre(&repo, &["--json", "status", "org"]);
    let v1: Value = serde_json::from_str(&st1).unwrap();
    assert!(
        v1["works"][0]["dispatchable"]
            .as_array()
            .unwrap()
            .is_empty(),
        "分支已建不应重复派工：{v1}"
    );

    // 3. 手写交接段落（含“试过但不通的路”和“需要 Lead 处理”），跑 done --summary 不覆盖手写段落，且 status 置顶提示
    std::fs::write(
        wt_core.join("src/alpha/mod.rs"),
        "pub fn a() -> u32 { 42 }\n",
    )
    .unwrap();
    git(&wt_core, &["add", "src/alpha/mod.rs"]);
    git(&wt_core, &["commit", "-m", "core impl"]);
    std::fs::create_dir_all(wt_core.join(".cadre/work/org/slices")).unwrap();
    std::fs::write(
        wt_core.join(".cadre/work/org/slices/core.md"),
        "# 切片交接：org / core\n\n## 结果\n\n初稿。\n\n## 试过但不通的路\n\n试过方案 X，内存超标。\n\n## 需要 Lead 处理\n\n需要确认是否开放外部接口。\n",
    )
    .unwrap();
    let (code, _, err) = cadre(&wt_core, &["done", "core", "--summary", "实现核心返回 42"]);
    assert_eq!(code, 0, "err={err}");
    let doc_after =
        std::fs::read_to_string(wt_core.join(".cadre/work/org/slices/core.md")).unwrap();
    assert!(doc_after.contains("实现核心返回 42"), "{doc_after}");
    assert!(
        doc_after.contains("试过方案 X，内存超标"),
        "done 不应覆盖手写段落：{doc_after}"
    );

    let (_, st2, _) = cadre(&repo, &["--json", "status", "org"]);
    let v2: Value = serde_json::from_str(&st2).unwrap();
    let alerts2 = v2["works"][0]["alerts"].as_array().unwrap();
    assert!(
        alerts2.iter().any(|a| a["message"]
            .as_str()
            .unwrap()
            .contains("需要确认是否开放外部接口")),
        "status 必须置顶展示需要 Lead 处理：{v2}"
    );
    assert!(
        alerts2
            .iter()
            .any(|a| a["message"].as_str().unwrap().contains("待独立只读复核")),
        "review=true 的切片验收后应提示待复核：{v2}"
    );

    // 4. 编译复核任务书 + 记录复核通过 + 改代码后复核自动失效
    let (code, rev_brief, err) = cadre(&repo, &["brief", "core", "--work", "org", "--review"]);
    assert_eq!(code, 0, "err={err}");
    assert!(rev_brief.contains("并发状态错乱"), "{rev_brief}");

    let (code, _, err) = cadre(
        &wt_core,
        &[
            "done",
            "core",
            "--review",
            "claude-opus",
            "--summary",
            "已核对并发边界与反例，无问题",
        ],
    );
    assert_eq!(code, 0, "err={err}");
    let (_, st3, _) = cadre(&repo, &["--json", "status", "org"]);
    let v3: Value = serde_json::from_str(&st3).unwrap();
    let core_s = &v3["works"][0]["slices"][0];
    assert_eq!(core_s["state"], "ready");
    assert_eq!(core_s["awaiting_review"], false);
    assert_eq!(core_s["evidence"]["trust"], "review");

    // 复核后再改业务代码并提交 → 复核与证据立即失效变为 needs_reverify
    std::fs::write(
        wt_core.join("src/alpha/mod.rs"),
        "pub fn a() -> u32 { 99 }\n",
    )
    .unwrap();
    git(&wt_core, &["add", "src/alpha/mod.rs"]);
    git(&wt_core, &["commit", "-m", "post-review edit"]);
    let (_, st4, _) = cadre(&repo, &["--json", "status", "org"]);
    let v4: Value = serde_json::from_str(&st4).unwrap();
    assert_eq!(
        v4["works"][0]["slices"][0]["state"], "needs_reverify",
        "复核后修改代码必须自动失效"
    );
}
