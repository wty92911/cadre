use super::*;

fn deny(k: &Kernel, token: &SessionToken, input: NewClaim, case: &str) -> Result<()> {
    let id = input.commitment.clone();
    let last = k.events(None, None, usize::MAX)?.pop().unwrap();
    let result = k.claim(token, input, WriteOpts::default())?;
    assert!(!result.gate.passed, "{case}: {result:?}");
    assert!(!result.gate.failures.is_empty(), "{case}");
    assert!(k.claims_of(&id)?.contains(&result));
    assert_eq!(
        k.commitment(&id)?.status,
        CommitmentStatus::Active,
        "{case}"
    );
    let events = k.events(None, Some(&last.id), 3)?;
    assert_eq!(
        events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(),
        [kinds::CLAIM_SUBMITTED, kinds::GATE_EVALUATED],
        "{case}"
    );
    assert_eq!(events[1].causation.as_ref(), Some(&events[0].id));
    assert_eq!(events[1].payload["claim"], result.id);
    assert_eq!(events[1].payload["gate"]["passed"], false);
    Ok(())
}

#[test]
fn false_claimer() -> Result<()> {
    let (k, clock, c) = fixture()?;
    let (_, t) = join(&k, &c.id)?;
    let other = open(&k, &c.goal, &[CHECK])?;
    let (_, stranger) = join(&k, &other.id)?;
    let clean = || receipt(CHECK, SHA, clock.now());
    let record = |token, r| k.record_sim(token, r, WriteOpts::default()).map(|r| r.id);
    // 已经有一张合格凭证，闸门仍然只能考虑本次明确引用的凭证。
    let good = record(&t, clean())?;
    let foreign = record(&stranger, clean())?;
    let dirty = record(
        &t,
        NewReceipt {
            dirty: true,
            ..clean()
        },
    )?;
    let mismatch = record(&t, receipt(CHECK, "def5678", clock.now()))?;
    let missing = record(
        &t,
        NewReceipt {
            sha: None,
            ..clean()
        },
    )?;
    let wrong = record(&t, receipt("cargo test restore_dummy", SHA, clock.now()))?;
    let failed = record(
        &t,
        NewReceipt {
            exit_code: 1,
            ..clean()
        },
    )?;
    for (case, ids) in [
        ("没有凭证", vec![]),
        ("记错编号", vec!["R-999".into()]),
        ("其他承诺", vec![foreign.clone()]),
        ("工作区脏", vec![dirty.clone()]),
        ("提交不符", vec![mismatch.clone()]),
        ("凭证缺 sha", vec![missing]),
        ("命令前缀相同", vec![wrong.clone()]),
        ("退出码非零", vec![failed.clone()]),
        ("分别满足命令和退出码", vec![wrong, failed]),
        ("混入脏凭证", vec![good.clone(), dirty]),
        ("混入其他承诺", vec![good.clone(), foreign]),
        ("混入错误提交", vec![good.clone(), mismatch]),
        ("混入不存在的凭证", vec![good.clone(), "R-999".into()]),
    ] {
        deny(&k, &t, claim(&c.id, SHA, ids), case)?;
    }
    let blank = record(&t, receipt(CHECK, " ", clock.now()))?;
    deny(&k, &t, claim(&c.id, " ", vec![blank]), "空白 sha")?;
    let valid = k.claim(&t, claim(&c.id, SHA, vec![good]), WriteOpts::default())?;
    assert!(valid.gate.passed && valid.gate.failures.is_empty());
    assert_eq!(k.commitment(&c.id)?.status, CommitmentStatus::Verified);
    Ok(())
}

#[test]
fn duplicate_receipts_cannot_replace_a_missing_check() -> Result<()> {
    let (k, clock) = memory()?;
    let c = open(&k, &goals(&k)?.id, &[CHECK, "cargo fmt --check"])?;
    let (_, t) = join(&k, &c.id)?;
    let r = k.record_sim(&t, receipt(CHECK, SHA, clock.now()), WriteOpts::default())?;
    deny(
        &k,
        &t,
        claim(&c.id, SHA, vec![r.id.clone(), r.id.clone()]),
        "重复引用",
    )?;
    k.release(&t, checkpoint("检查格式"))?;
    let (_, next) = join(&k, &c.id)?;
    let fmt = k.record_sim(
        &next,
        receipt(" cargo fmt --check\n", SHA, clock.now()),
        WriteOpts::default(),
    )?;
    let result = k.claim(
        &next,
        claim(&c.id, SHA, vec![r.id, fmt.id]),
        WriteOpts::default(),
    )?;
    assert!(result.gate.passed);
    Ok(())
}

#[test]
fn no_checks_still_requires_a_success() -> Result<()> {
    let (k, clock) = memory()?;
    let c = open(&k, &goals(&k)?.id, &[])?;
    let (_, t) = join(&k, &c.id)?;
    deny(&k, &t, claim(&c.id, SHA, vec![]), "空验收")?;
    let r = receipt(CHECK, SHA, clock.now());
    let fail = k.record_sim(
        &t,
        NewReceipt {
            exit_code: 2,
            ..r.clone()
        },
        WriteOpts::default(),
    )?;
    deny(&k, &t, claim(&c.id, SHA, vec![fail.id]), "唯一凭证失败")?;
    let pass = k.record_sim(&t, r, WriteOpts::default())?;
    assert!(
        k.claim(&t, claim(&c.id, SHA, vec![pass.id]), WriteOpts::default())?
            .gate
            .passed
    );
    Ok(())
}

// M0 的幂等键是全账本共享的。这里记录其与声明闸门组合后的误报风险。
#[test]
fn replay_must_not_report_another_commitment_as_passed() -> Result<()> {
    let (k, clock, a) = fixture()?;
    let b = open(&k, &a.goal, &[CHECK])?;
    let (_, first) = join(&k, &a.id)?;
    let (_, second) = join(&k, &b.id)?;
    let key = || WriteOpts {
        idempotency_key: Some("claim:1".into()),
    };
    let r = k.record_sim(
        &first,
        receipt(CHECK, SHA, clock.now()),
        WriteOpts::default(),
    )?;
    let passed = k.claim(&first, claim(&a.id, SHA, vec![r.id]), key())?;
    assert!(passed.gate.passed);
    let replay = k.claim(&second, claim(&b.id, SHA, vec![]), key());
    assert_eq!(k.commitment(&b.id)?.status, CommitmentStatus::Active);
    assert!(
        !matches!(&replay, Ok(c) if c.gate.passed),
        "对 {} 发起声明却返回 {replay:?}",
        b.id
    );
    Ok(())
}

/// false-claimer 的变体（审计 001 第 11 项）：绕开受信执行路径，直接经 Rust API 上报
/// 一张"退出码 0"的凭证。闸门不收。
#[test]
fn false_claimer_forges_receipt_via_api() -> Result<()> {
    let (k, clock, c) = fixture()?;
    let (_, t) = join(&k, &c.id)?;
    let forged = k.record_receipt(&t, receipt(CHECK, SHA, clock.now()), WriteOpts::default())?;
    assert!(!forged.executed);
    deny(
        &k,
        &t,
        claim(&c.id, SHA, vec![forged.id]),
        "上报凭证冒充执行",
    )?;
    let real = k.record_sim(&t, receipt(CHECK, SHA, clock.now()), WriteOpts::default())?;
    assert!(
        k.claim(&t, claim(&c.id, SHA, vec![real.id]), WriteOpts::default())?
            .gate
            .passed
    );
    Ok(())
}
