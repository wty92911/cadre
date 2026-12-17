use super::*;
use cadre_kernel::TickFinding;
use std::sync::Barrier;

#[test]
fn zombie() -> Result<()> {
    let (k, clock, c) = fixture()?;
    let msg = k.send_message(
        &Actor::Principal,
        message(&c.id, "请查收"),
        WriteOpts::default(),
    )?;
    let (mut session, mut token) = join(&k, &c.id)?;
    let (mut attempts, mut ended, mut stale) = (0, 0, 0);
    for tick in [true, false] {
        let r = k.record_receipt(
            &token,
            receipt(CHECK, SHA, clock.now()),
            WriteOpts::default(),
        )?;
        clock.advance(TTL + 1);
        if tick {
            assert_eq!(
                k.tick()?,
                [TickFinding::LeaseExpired {
                    scope: c.id.clone(),
                    session: session.id.clone()
                }]
            );
        }
        let (successor, fresh) = join(&k, &c.id)?;
        assert_eq!(successor.epoch, session.epoch + 1);
        assert_eq!(
            k.session(&session.id)?.end_reason,
            Some(EndReason::LeaseLost)
        );
        let before = k.events(None, None, usize::MAX)?;
        let lease = k.lease(&c.id)?;
        let opts = WriteOpts::default;
        for outcome in [
            k.checkpoint(&token, checkpoint("继续写"), opts())
                .map(|_| ()),
            k.release(&token, checkpoint("错误交接")).map(|_| ()),
            k.record_receipt(&token, receipt(CHECK, SHA, clock.now()), opts())
                .map(|_| ()),
            k.claim(&token, claim(&c.id, SHA, vec![r.id]), opts())
                .map(|_| ()),
            k.open_commitment(&token, work(&c.goal, &[CHECK]), opts())
                .map(|_| ()),
            k.decide(&token, decision(&c.id), opts()).map(|_| ()),
            k.message_from_session(&token, message(&c.id, "已结束"), opts())
                .map(|_| ()),
            k.consume_messages(&token, std::slice::from_ref(&msg.id)),
        ] {
            attempts += 1;
            match outcome.unwrap_err().code {
                ErrorCode::SessionEnded => ended += 1,
                ErrorCode::StaleEpoch => stale += 1,
                other => panic!("意外错误 {other:?}"),
            }
        }
        assert_eq!(k.events(None, None, usize::MAX)?, before);
        assert_eq!(k.lease(&c.id)?, lease);
        assert_eq!(k.pending_messages(&c.id)?, std::slice::from_ref(&msg));
        k.checkpoint(&fresh, checkpoint("接手"), opts())?;
        (session, token) = (successor, fresh);
    }
    eprintln!("zombie: SESSION_ENDED={ended}, STALE_EPOCH={stale}, attempts={attempts}");
    assert_eq!(attempts, 16);
    assert_eq!(ended + stale, attempts);
    Ok(())
}

#[test]
fn expiry_is_strict_and_unreaped_holder_can_renew() -> Result<()> {
    let (k, clock, c) = fixture()?;
    let (_, token) = join(&k, &c.id)?;
    clock.advance(TTL);
    assert!(k.tick()?.is_empty());
    assert_eq!(join(&k, &c.id).unwrap_err().code, ErrorCode::LeaseHeld);
    clock.advance(1);
    k.checkpoint(&token, checkpoint("续租"), WriteOpts::default())?;
    assert_eq!(k.lease(&c.id)?.unwrap().expires_at, clock.now() + TTL);
    assert!(k.tick()?.is_empty());
    Ok(())
}

#[test]
fn two_instances_race_for_an_overdue_lease() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let clock = Arc::new(ManualClock::default());
    let a = Kernel::open(&path, config(), clock.clone())?;
    let b = Kernel::open(&path, config(), clock.clone())?;
    let c = open(&a, &goals(&a)?.id, &[CHECK])?;
    let (old, _) = join(&a, &c.id)?;
    clock.advance(TTL + 1);
    let barrier = Barrier::new(2);
    let race = |k: &Kernel| {
        barrier.wait();
        join(k, &c.id)
    };
    let outcomes = std::thread::scope(|scope| {
        let first = scope.spawn(|| race(&a));
        let second = race(&b);
        (first.join().unwrap(), second)
    });
    let (winner, token) = match outcomes {
        (Ok(w), Err(e)) | (Err(e), Ok(w)) if e.code == ErrorCode::LeaseHeld => w,
        _ => panic!("抢租约必须恰好一胜一负，输家应收到 LEASE_HELD"),
    };
    assert_eq!(winner.epoch, old.epoch + 1);
    for k in [&a, &b] {
        assert_eq!(k.running_sessions()?, std::slice::from_ref(&winner));
        assert_eq!(k.lease(&c.id)?.unwrap().session, winner.id);
        assert_eq!(k.authenticate(&token)?, winner);
        assert_eq!(k.session(&old.id)?.end_reason, Some(EndReason::LeaseLost));
        assert_eq!(
            k.events(Some(&c.id), None, 100)?
                .iter()
                .filter(|e| e.kind == kinds::LEASE_EXPIRED)
                .count(),
            1
        );
        k.verify_chain()?;
    }
    Ok(())
}

#[test]
fn idempotent_retry_after_takeover_does_not_renew_or_rewrite() -> Result<()> {
    let (k, clock, c) = fixture()?;
    let (_, t) = join(&k, &c.id)?;
    let key = || WriteOpts {
        idempotency_key: Some("cp:1".into()),
    };
    let first = k.checkpoint(&t, checkpoint("初稿"), key())?;
    clock.advance(TTL + 1);
    let (_, fresh) = join(&k, &c.id)?;
    k.checkpoint(&fresh, checkpoint("新班次"), WriteOpts::default())?;
    k.rebuild_projections()?;
    let before = k.events(None, None, usize::MAX)?;
    // 重试必须是同一份请求；同一个键换了内容属于误用，报 INVALID_INPUT（C-7）。
    assert_eq!(k.checkpoint(&t, checkpoint("初稿"), key())?, first);
    assert_eq!(
        k.checkpoint(&t, checkpoint("重试"), key())
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        k.checkpoint(&SessionToken("伪造".into()), checkpoint("重试"), key())
            .unwrap_err()
            .code,
        ErrorCode::BadToken
    );
    assert_eq!(
        k.decide(&t, decision(&c.id), key()).unwrap_err().code,
        ErrorCode::InvalidInput
    );
    assert_eq!(k.events(None, None, usize::MAX)?, before);
    assert_eq!(k.checkpoints(&c.id, 1)?[0].next_action, "新班次");
    Ok(())
}

#[test]
fn looper() -> Result<()> {
    let (k, _, c) = fixture()?;
    let (s, t) = join(&k, &c.id)?;
    for (i, action) in [
        " Retry  X ",
        "retry\tX",
        "retry x",
        "RETRY X",
        "retry x",
        "换路线",
        "换路线",
        "换路线",
    ]
    .iter()
    .enumerate()
    {
        k.checkpoint(&t, checkpoint(action), WriteOpts::default())?;
        let expected = if matches!(i, 2 | 7) {
            vec![TickFinding::LoopDetected {
                scope: c.id.clone(),
                session: s.id.clone(),
                next_action: (*action).into(),
            }]
        } else {
            vec![]
        };
        assert_eq!(k.tick()?, expected, "第 {} 次", i + 1);
        if i == 2 {
            k.rebuild_projections()?;
        }
        assert!(k.tick()?.is_empty());
    }
    assert_eq!(
        k.events(Some(&c.id), None, 100)?
            .iter()
            .filter(|e| e.kind == kinds::LOOP_DETECTED)
            .count(),
        2
    );
    Ok(())
}

#[test]
#[ignore = "BUG: send_message 接受失租会话自报的 Actor，绕过令牌和 fencing"]
fn zombie_cannot_impersonate_a_session_through_send_message() -> Result<()> {
    let (k, clock, c) = fixture()?;
    let (s, _) = join(&k, &c.id)?;
    clock.advance(TTL + 1);
    k.tick()?;
    let actor = Actor::Session {
        id: s.id,
        seat: s.seat,
        runner: s.runner,
        model: s.model,
    };
    let sent = k.send_message(&actor, message(&c.id, "冒充旧班次"), WriteOpts::default());
    assert!(sent.is_err(), "应拒绝无令牌的会话写入，实际为 {sent:?}");
    Ok(())
}

#[test]
#[ignore = "BUG: 持有一个承诺的令牌可以在另一个被占用的承诺上写决定"]
fn decision_requires_authority_over_destination() -> Result<()> {
    let (k, _, a) = fixture()?;
    let b = open(&k, &a.goal, &[CHECK])?;
    let (_, token) = join(&k, &a.id)?;
    let (holder, _) = join(&k, &b.id)?;
    let result = k.decide(&token, decision(&b.id), WriteOpts::default());
    let packet = brief(&k, &holder, 8000)?;
    assert!(
        result.is_err() && !packet.markdown.contains("使用 UTF-8"),
        "越权决定不应生效，实际为 {result:?}"
    );
    Ok(())
}
