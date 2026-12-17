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

    // 规则 3：凭证 sha 与声明一致，且不是 dirty。
    for r in &usable {
        match r.sha.as_deref().map(str::trim) {
            Some(rs) if rs == sha => {}
            Some(rs) => failures.push(format!(
                "规则3（sha 一致）：凭证 {} 跑在 {rs} 上，声明的是 {sha}。复现：检出 {sha} 后 \
                 `{}`",
                r.id,
                run_command_line(&r.cmd)
            )),
            None => failures.push(format!(
                "规则3（sha 一致）：凭证 {} 没有记录 sha（不在 git 仓库里跑的？）。复现：在仓库里检出 \
                 {sha} 后 `{}`",
                r.id,
                run_command_line(&r.cmd)
            )),
        }
        if r.dirty {
            failures.push(format!(
                "规则3（干净）：凭证 {} 是在有未提交改动时跑的。复现：提交并推送改动后 `{}`",
                r.id,
                run_command_line(&r.cmd)
            ));
        }
    }

    let checks = &c.acceptance.checks;
    if checks.is_empty() {
        // 规则 5：没有检查时，至少一张退出码为 0 的凭证。
        if !usable.iter().any(|r| r.exit_code == 0) {
            failures.push(format!(
                "规则5（至少一张通过的凭证）：承诺 {} 没有写检查，但引用的凭证里没有退出码为 0 的。\
                 复现：`cadre run -- <能证明完成的命令>`，再把凭证 ID 加进 `--receipt`",
                c.id
            ));
        }
    } else {
        // 规则 4：每条检查都有被引用的凭证满足（命令一致、退出码 0）。
        for check in checks {
            let run = check.run.trim();
            let ok = usable.iter().any(|r| {
                r.cmd.trim() == run
                    && match check.expect {
                        Expect::Exit0 => r.exit_code == 0,
                    }
            });
            if !ok {
                let tried: Vec<String> = usable
                    .iter()
                    .filter(|r| r.cmd.trim() == run)
                    .map(|r| format!("{}（退出码 {}）", r.id, r.exit_code))
                    .collect();
                let why = if tried.is_empty() {
                    "没有命令一致的凭证".to_string()
                } else {
                    format!("命令一致的凭证都没过：{}", tried.join("、"))
                };
                failures.push(format!(
                    "规则4（检查）：检查 `{run}` 没有满足的凭证，{why}。复现：`{}`",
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
