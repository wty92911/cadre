// Cadre 默认授权策略（示意，实现时以 Cedar schema 校验为准）
//
// 实体：
//   principal  席位会话 Session，父实体是 Seat（如 Seat::"steward"）
//   action     动作；副作用类动作属于动作组 Action::"effects"
//   resource   Goal / Commitment / Project / Realm
//
// context 由守门计算：
//   door                "local" | "two_way" | "one_way"
//   radius              "sandbox" | "project" | "realm" | "external"
//   in_scope            会话是否持有该范围的租约
//   within_budget       是否在本期预算内
//   delegation_depth    当前委派深度
//   gate                完成闸门结果："passed" | "failed" | "pending"
//   weakens_acceptance  这次修改是否削弱验收或不变量
//   tainted             会话是否读过不可信内容
//   cross_realm         是否跨 realm
//   within_chief_limit  是否在 Chief 的授权额度内（seats.toml 的 [seats.chief.limits]）
//   approval            （可选）已获得的批准，approval.by 为批准者
//
// 结果映射（docs/design/05-governance.md §2）：
//   forbid + @on_deny("reject")  → deny
//   forbid + @on_deny("ask")     → ask
//   permit + @level("act" | "act_and_log")，多条命中时取最谨慎的
//   什么都没命中                  → ask（不知道就问）

// ---------------------------------------------------------------- 双向门：自己定

@id("ledger-writes-in-scope")
@level("act")
permit (
  principal,
  action in [
    Action::"checkpoint.write", Action::"commitment.write", Action::"claim.submit",
    Action::"decision.record", Action::"decision.escalate", Action::"message.send",
    Action::"andon.pull", Action::"tension.file"
  ],
  resource
)
when { context.in_scope };

@id("staff-within-budget")
@level("act")
permit (principal, action == Action::"staff.request", resource)
when {
  (principal in Seat::"steward" || principal in Seat::"operator") &&
  context.within_budget &&
  context.delegation_depth < 3
};

@id("child-goal-within-budget")
@level("act")
permit (principal in Seat::"steward", action == Action::"goal.child.create", resource)
when { context.within_budget && context.delegation_depth < 3 };

// 推 cadre/* 分支在沙箱内用受限凭据完成，不经过这里；开 PR、重跑 CI 等走 forge.write
@id("forge-writes-in-project")
@level("act")
permit (principal, action == Action::"forge.write", resource)
when { context.in_scope && context.door == "two_way" && context.radius == "project" };

// 各席位交回自己的输出
@id("seat-outputs")
@level("act")
permit (principal, action, resource)
when {
  (principal in Seat::"auditor" && action == Action::"audit.report") ||
  (principal in Seat::"challenger" && action == Action::"challenge.raise") ||
  (principal in Seat::"curator" &&
    action in [Action::"digest.write", Action::"lesson.write", Action::"proposal.file"])
};

// ---------------------------------------------------------------- Chief：授权额度内做了报

@id("chief-within-limit")
@level("act_and_log")
permit (
  principal in Seat::"chief",
  action in [Action::"budget.allocate", Action::"decision.triage"],
  resource
)
when { context.within_chief_limit };

// ---------------------------------------------------------------- 已获批准：照批准执行
// 你批准后，同一请求带着 approval 再判一次。forbid 仍然优先，所以席位边界和 realm 墙照样生效。

@id("approved-by-principal")
@level("act_and_log")
permit (principal, action, resource)
when { context has approval && context.approval.by == "principal" };

// ---------------------------------------------------------------- 合入：闸门通过后做了报

@id("merge-after-gate")
@level("act_and_log")
permit (principal in Seat::"steward", action == Action::"git.merge", resource)
when { context.gate == "passed" && context.door == "two_way" };

// ---------------------------------------------------------------- 单向门：先问

@id("one-way-needs-principal")
@on_deny("ask")
forbid (principal, action, resource)
when { context.door == "one_way" }
unless { context has approval && context.approval.by == "principal" };

@id("no-weakening")
@on_deny("ask")
forbid (principal, action == Action::"commitment.write", resource)
when { context.weakens_acceptance }
unless { context has approval && context.approval.by == "principal" };

// ---------------------------------------------------------------- 污染：不能直接触发对外动作

@id("tainted-external")
@on_deny("ask")
forbid (principal, action in Action::"effects", resource)
when { context.tainted && context.radius == "external" }
unless { context has approval };

// ---------------------------------------------------------------- 席位边界：硬拒绝

@id("auditor-writes-reports-only")
@on_deny("reject")
forbid (principal in Seat::"auditor", action, resource)
unless { action == Action::"audit.report" || action == Action::"tension.file" };

@id("curator-proposes-only")
@on_deny("reject")
forbid (principal in Seat::"curator", action, resource)
unless {
  action in [
    Action::"digest.write", Action::"lesson.write", Action::"proposal.file",
    Action::"tension.file", Action::"message.send"
  ]
};

// ---------------------------------------------------------------- realm 之间：只有经批准的迁移

@id("realm-wall")
@on_deny("reject")
forbid (principal, action, resource)
when { context.cross_realm }
unless {
  action == Action::"knowledge.promote" &&
  context has approval && context.approval.by == "principal"
};
