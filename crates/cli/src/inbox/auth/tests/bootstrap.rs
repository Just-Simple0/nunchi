use super::*;

#[tokio::test(start_paused = true)]
async fn bogus_codes_only_read_keychain_at_shared_refresh_boundaries() {
    let store = Arc::new(CountingStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let value = issuer.issue(false, false).unwrap();
    let path = issuer.issue(false, true).unwrap();
    let code = path.strip_prefix("/v1/bootstrap/").unwrap();
    let bearer_reads = store.reads.load(Ordering::SeqCst);
    let code_reads = store.bootstrap_reads.load(Ordering::SeqCst);
    let auth = Auth::new(Token::new("alpha".into(), store.clone()).unwrap())
        .await
        .unwrap();
    for second in 0..=90 {
        for i in 0..20 {
            let bogus = format!("{:043}", second * 20 + i);
            assert!(matches!(
                auth.bootstrap(Some(&bogus)).await,
                Err(StatusCode::NOT_FOUND | StatusCode::TOO_MANY_REQUESTS)
            ));
        }
        assert_eq!(auth.bearer(Some(&value)).await, Ok(()));
        let expected = 1 + second / 30;
        assert_eq!(store.reads.load(Ordering::SeqCst) - bearer_reads, expected);
        assert_eq!(
            store.bootstrap_reads.load(Ordering::SeqCst) - code_reads,
            expected
        );
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    assert!(auth.bootstrap(Some(code)).await.unwrap() == value);
    let after = store.bootstrap_reads.load(Ordering::SeqCst);
    assert!(matches!(
        auth.bootstrap(Some(code)).await,
        Err(StatusCode::TOO_MANY_REQUESTS)
    ));
    assert_eq!(store.bootstrap_reads.load(Ordering::SeqCst), after);
}

#[tokio::test(start_paused = true)]
async fn newly_issued_code_waits_for_refresh_without_being_consumed() {
    let store = Arc::new(MemoryStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let value = issuer.issue(false, false).unwrap();
    let auth = Auth::new(Token::new("alpha".into(), store).unwrap())
        .await
        .unwrap();
    let path = issuer.issue(false, true).unwrap();
    let code = path.strip_prefix("/v1/bootstrap/").unwrap();
    tokio::time::advance(Duration::from_secs(29)).await;
    assert!(matches!(
        auth.bootstrap(Some(code)).await,
        Err(StatusCode::NOT_FOUND)
    ));
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(auth.bootstrap(Some(code)).await.unwrap() == value);
}

#[tokio::test(start_paused = true)]
async fn rotated_cached_code_fails_locked_recheck_and_is_evicted() {
    let store = Arc::new(CountingStore::default());
    let issuer = Token::new("alpha".into(), store.clone()).unwrap();
    let first = issuer.issue(false, true).unwrap();
    let old = first.strip_prefix("/v1/bootstrap/").unwrap();
    let auth = Auth::new(Token::new("alpha".into(), store.clone()).unwrap())
        .await
        .unwrap();
    let second = issuer.issue(true, true).unwrap();
    let reads = store.bootstrap_reads.load(Ordering::SeqCst);
    for _ in 0..2 {
        assert!(matches!(
            auth.bootstrap(Some(old)).await,
            Err(StatusCode::NOT_FOUND)
        ));
    }
    assert_eq!(store.bootstrap_reads.load(Ordering::SeqCst), reads + 1);
    tokio::time::advance(Duration::from_secs(30)).await;
    let new = second.strip_prefix("/v1/bootstrap/").unwrap();
    assert!(auth.bootstrap(Some(new)).await.unwrap() == issuer.load().unwrap());
}
