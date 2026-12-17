use super::*;
use rusqlite::Connection;

fn disk() -> Result<(tempfile::TempDir, Kernel, Connection)> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    let k = Kernel::open(&path, config(), Arc::new(ManualClock::default()))?;
    let sql = Connection::open(path).unwrap();
    Ok((dir, k, sql))
}

#[test]
fn hash_chain_locates_every_corrupted_payload() -> Result<()> {
    let (_dir, k, sql) = disk()?;
    let c = open(&k, &goals(&k)?.id, &[CHECK])?;
    let (_, t) = join(&k, &c.id)?;
    k.checkpoint(&t, checkpoint("最后验收"), WriteOpts::default())?;
    let r = k.record_receipt(&t, receipt(CHECK, SHA, 0), WriteOpts::default())?;
    k.claim(&t, claim(&c.id, SHA, vec![r.id]), WriteOpts::default())?;
    k.release(&t, checkpoint("归档"))?;
    let events = k.events(None, None, usize::MAX)?;
    assert_eq!(k.verify_chain()?, events.len() as u64);
    for (i, e) in events.iter().enumerate() {
        let original: String = sql
            .query_row("SELECT payload FROM events WHERE id=?1", [&e.id], |row| {
                row.get(0)
            })
            .unwrap();
        // 一次只改一行。既测仍能解码的 JSON，也测解析失败的路径。
        for replacement in [r#"{"changed":true}"#, "{"] {
            assert_eq!(
                sql.execute(
                    "UPDATE events SET payload=?1 WHERE id=?2",
                    [replacement, &e.id]
                )
                .unwrap(),
                1
            );
            let err = k.verify_chain().unwrap_err();
            assert_eq!(err.code, ErrorCode::Storage);
            assert!(err.message.contains(&e.id), "第 {} 条: {err}", i + 1);
            assert!(err.message.contains(&format!("第 {} 个", i + 1)), "{err}");
        }
        sql.execute(
            "UPDATE events SET payload=?1 WHERE id=?2",
            [&original, &e.id],
        )
        .unwrap();
        assert_eq!(k.verify_chain()?, events.len() as u64);
    }
    Ok(())
}

#[test]
#[ignore = "BUG: schema 从 i64 截断为 u16，增加 65536 后哈希校验仍通过"]
fn hash_chain_rejects_schema_overflow() -> Result<()> {
    let (_dir, k, sql) = disk()?;
    goals(&k)?;
    assert_eq!(
        sql.execute("UPDATE events SET schema=schema+65536 WHERE pos=1", [])
            .unwrap(),
        1
    );
    assert_eq!(k.verify_chain().unwrap_err().code, ErrorCode::Storage);
    Ok(())
}

// 交叉检查会话、租约和声明投影，避免只查以 scope 为主键的租约表而漏掉双持。
fn invariants(k: &Kernel, scopes: &[Id], seed: u64, step: usize) -> Result<()> {
    let running = k.running_sessions()?;
    for scope in scopes {
        let holders: Vec<_> = running.iter().filter(|s| s.scope == *scope).collect();
        let lease = k.lease(scope)?;
        match (holders.as_slice(), lease) {
            ([], None) => {}
            ([s], Some(l)) if s.id == l.session && s.epoch == l.epoch => {}
            state => panic!("seed={seed} step={step} {scope}: {state:?}"),
        }
        let verified = k.commitment(scope)?.status == CommitmentStatus::Verified;
        let claims = k.claims_of(scope)?;
        let passed: Vec<_> = claims.iter().filter(|c| c.gate.passed).collect();
        assert_eq!(
            passed.len(),
            usize::from(verified),
            "seed={seed} step={step} {scope}"
        );
        if let [claim] = passed.as_slice() {
            assert!(claim.gate.failures.is_empty());
            assert!(
                k.receipts_of(scope)?
                    .iter()
                    .any(|r| claim.receipts.contains(&r.id)
                        && r.scope == *scope
                        && r.sha.as_ref() == Some(&claim.sha)
                        && r.cmd == CHECK
                        && !r.dirty
                        && r.exit_code == 0)
            );
        }
    }
    k.verify_chain()?;
    Ok(())
}

#[test]
fn seeded_interleavings() -> Result<()> {
    let mut successes = 0;
    let mut failures = 0;
    for seed in 0..100 {
        let (k, clock, c) = fixture()?;
        let scopes = [c.id, open(&k, &c.goal, &[CHECK])?.id];
        let mut tokens = [None, None];
        let mut rng = Schedule(seed);
        for step in 0..16 {
            let i = rng.pick(scopes.len());
            let scope = &scopes[i];
            if let Some(lease) = k.lease(scope)? {
                let t = tokens[i].as_ref().unwrap();
                match rng.pick(8) {
                    0 => {
                        clock.advance(TTL + 1);
                        k.tick()?;
                    }
                    1 => {
                        clock.advance(TTL + 1);
                        let (new, fresh) = join(&k, scope)?;
                        assert_eq!(new.epoch, lease.epoch + 1);
                        assert!(matches!(
                            k.release(t, checkpoint("抢回")).unwrap_err().code,
                            ErrorCode::SessionEnded | ErrorCode::StaleEpoch
                        ));
                        tokens[i] = Some(fresh);
                    }
                    2 => {
                        k.release(t, checkpoint("下班"))?;
                    }
                    3 => {
                        k.end_session(&lease.session, EndReason::Killed)?;
                    }
                    4 => {
                        k.rebuild_projections()?;
                    }
                    5 => {
                        clock.advance(TTL / 2);
                        k.checkpoint(t, checkpoint("排查"), WriteOpts::default())?;
                    }
                    mode => {
                        let mut input = receipt(CHECK, SHA, clock.now());
                        input.dirty = mode == 6;
                        let r = k.record_receipt(t, input, WriteOpts::default())?;
                        let result =
                            k.claim(t, claim(scope, SHA, vec![r.id]), WriteOpts::default())?;
                        assert_eq!(result.gate.passed, !r.dirty, "seed={seed} step={step}");
                        if result.gate.passed {
                            successes += 1;
                            k.end_session(&lease.session, EndReason::Completed)?;
                        } else {
                            failures += 1;
                        }
                    }
                }
            } else if k.commitment(scope)?.status == CommitmentStatus::Verified {
                assert_eq!(join(&k, scope).unwrap_err().code, ErrorCode::InvalidState);
            } else {
                tokens[i] = Some(join(&k, scope)?.1);
            }
            invariants(&k, &scopes, seed, step)?;
        }
    }
    assert!(successes > 0 && failures > 0);
    Ok(())
}
