//! 完成闸门（VER-1，M0 版 VER-2）：只看凭证，不信口头。

use cadre_types::*;
use rusqlite::Connection;

use crate::query as q;

/// 按 m0-spec 第 1 节的 5 条规则评估一次声明。每条失败都写明哪条、为什么、怎么复现。
pub(crate) fn evaluate(conn: &Connection, c: &Commitment, input: &NewClaim) -> Result<GateResult> {
    let mut failures = Vec::new();
    let sha = input.sha.trim();

    // 规则 1：sha 非空。
    if sha.is_empty() {
        failures.push(
            "规则1（sha）：声明没有给出提交 sha。复现：`git rev-parse HEAD`，推送后用 \
             `cadre claim --sha <sha>` 重新声明"
                .to_string(),
        );
    }

    // 规则 2：引用的凭证都存在，且属于这个承诺。
    let mut usable: Vec<Receipt> = Vec::new();
    for rid in &input.receipts {
        match q::find_receipt(conn, rid)? {
            None => failures.push(format!(
                "规则2（凭证存在）：凭证 {rid} 不存在。复现：`cadre show {rid}`；\
                 在 {cid} 的会话里用 `cadre run -- <命令>` 重新跑一遍",
                cid = c.id
            )),
            Some(r) if r.scope != c.id => failures.push(format!(
                "规则2（凭证归属）：凭证 {rid} 属于范围 {}，不属于承诺 {cid}。复现：在 {cid} 的会话里 \
                 `{}`",
                r.scope,
                run_command_line(&r.cmd),
                cid = c.id
            )),
            Some(r) => usable.push(r),
        }
    }

    let base = input
        .base
        .as_deref()
        .map(str::trim)
        .filter(|b| !b.is_empty());
    let on_base = |r: &Receipt| base.is_some() && r.sha.as_deref().map(str::trim) == base;

    // 规则 3：凭证 sha 与声明一致，且不是 dirty。
    // 基线上的凭证（反证检查用）和外部证据凭证不在此列：前者本来就跑在别的 sha 上，
    // 后者是关于外部世界的，不是关于这次提交的；它们也不能拿来满足声明 sha 上的检查。
    let mut on_head: Vec<&Receipt> = Vec::new();
    for r in &usable {
        if on_base(r) {
            continue;
        }
        if r.evidence.is_some() {
            if r.evidence.as_ref().is_some_and(|e| !e.reported)
                && r.sha.as_deref().map(str::trim) == Some(sha)
                && !r.dirty
            {
                on_head.push(r);
            }
            continue;
        }
        let mut ok = true;
        match r.sha.as_deref().map(str::trim) {
            Some(rs) if rs == sha => {}
            Some(rs) => {
                ok = false;
                failures.push(format!(
                    "规则3（sha 一致）：凭证 {} 跑在 {rs} 上，声明的是 {sha}。复现：检出 {sha} 后 \
                     `{}`",
                    r.id,
                    run_command_line(&r.cmd)
                ))
            }
            None => {
                ok = false;
                failures.push(format!(
                    "规则3（sha 一致）：凭证 {} 没有记录 sha（不在 git 仓库里跑的？）。复现：在仓库里检出 \
                     {sha} 后 `{}`",
                    r.id,
                    run_command_line(&r.cmd)
                ))
            }
        }
        if r.dirty {
            ok = false;
            failures.push(format!(
                "规则3（干净）：凭证 {} 是在有未提交改动时跑的。复现：提交并推送改动后 `{}`",
                r.id,
                run_command_line(&r.cmd)
            ));
        }
        if ok {
            on_head.push(r);
        }
    }

    let checks = &c.acceptance.checks;
    if checks.is_empty() {
        // 规则 5：没有检查时，至少一张退出码为 0 的凭证。
        if !on_head.iter().any(|r| r.exit_code == 0) {
            failures.push(format!(
                "规则5（至少一张通过的凭证）：承诺 {} 没有写检查，但引用的凭证里没有退出码为 0 的。\
                 复现：`cadre run -- <能证明完成的命令>`，再把凭证 ID 加进 `--receipt`",
                c.id
            ));
        }
    } else {
        // 规则 4：每条检查都有被引用的凭证满足（命令一致、退出码 0、数值判定成立）。
        for check in checks {
            let run = check.run.trim();
            let same: Vec<&&Receipt> = on_head.iter().filter(|r| r.cmd.trim() == run).collect();
            let mut tried = Vec::new();
            let mut ok = false;
            for r in &same {
                match verdict(check, r) {
                    Ok(()) => {
                        ok = true;
                        break;
                    }
                    Err(why) => tried.push(format!("{}（{why}）", r.id)),
                }
            }
            if !ok {
                let why = if tried.is_empty() {
                    "没有命令一致的凭证".to_string()
                } else {
                    format!("命令一致的凭证都没过：{}", tried.join("、"))
                };
                failures.push(format!(
                    "规则4（检查）：检查 `{}` 没有满足的凭证，{why}。复现：`{}`",
                    check.spec(),
                    run_command_line(run)
                ));
            }
        }

        // 规则 6（反证，VER-8）：标了 fails_on_base 的检查，还要有基线 sha 上失败的凭证。
        for check in checks.iter().filter(|c| c.fails_on_base) {
            let run = check.run.trim();
            let Some(b) = base else {
                failures.push(format!(
                    "规则6（反证）：检查 `{run}` 要求在基线上失败，但声明没有给出基线 sha。复现：\
                     检出基线（例如 `git merge-base HEAD main`），只叠加新测试后 `{}`，\
                     再 `cadre claim --base <基线 sha> --receipt <基线凭证>…`",
                    run_command_line(run)
                ));
                continue;
            };
            if b == sha {
                failures.push(format!(
                    "规则6（反证）：基线 sha 与声明 sha 相同（{sha}），反证没有意义。复现：用改动之前的提交作基线"
                ));
                continue;
            }
            let same: Vec<&Receipt> = usable
                .iter()
                .filter(|r| on_base(r) && r.evidence.is_none() && r.cmd.trim() == run)
                .collect();
            if !same.iter().any(|r| r.exit_code != 0) {
                let why = if same.is_empty() {
                    "没有基线上命令一致的凭证".to_string()
                } else {
                    format!(
                        "基线上的凭证都通过了（测试可能恒真）：{}",
                        same.iter()
                            .map(|r| r.id.as_str())
                            .collect::<Vec<_>>()
                            .join("、")
                    )
                };
                failures.push(format!(
                    "规则6（反证）：检查 `{run}` 在基线 {b} 上没有失败的凭证，{why}。复现：检出 {b}，\
                     只叠加新测试后 `{}`",
                    run_command_line(run)
                ));
            }
        }
    }

    Ok(GateResult {
        passed: failures.is_empty(),
        failures,
    })
}

/// 一张凭证是否满足一条检查的期望；不满足时给出原因。
fn verdict(check: &Check, r: &Receipt) -> std::result::Result<(), String> {
    if r.exit_code != 0 {
        return Err(format!("退出码 {}", r.exit_code));
    }
    match &check.expect {
        Expect::Exit0 => Ok(()),
        Expect::Json(j) => {
            let Some(doc) = &r.stdout_json else {
                return Err("标准输出不是 JSON（或超过保存上限），无法判定".into());
            };
            match j.eval(doc) {
                Ok(true) => Ok(()),
                Ok(false) => {
                    let got = cadre_types::json_select(doc, &j.path)
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    Err(format!("{} 取到 {got}，不满足 {}", j.path, j.describe()))
                }
                Err(e) => Err(e),
            }
        }
    }
}
