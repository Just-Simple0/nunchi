use super::*;
use nunchi_core::model::RouteBlock;

fn enable(ledger: &Ledger, block: &RouteBlock) -> bool {
    ledger
        .enable_reviewed(
            "demo",
            Transport::Private,
            (block.changed_ms, block.confirm.as_deref().unwrap()),
        )
        .unwrap()
}

#[test]
fn overflow_preserves_oldest_reasons_and_invalidates_stale_confirmation() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let current = || {
        ledger
            .route_block("demo", Transport::Private)
            .unwrap()
            .unwrap()
    };
    for n in 0..100 {
        let reason = format!("경고-{n:03}-{}", "x".repeat(48));
        ledger
            .disable_route("demo", Transport::Private, &reason)
            .unwrap();
    }
    let summary = current();
    assert!(summary.reason.raw().len() <= 512);
    assert!(summary.reason.raw().starts_with("경고-000-"));
    let visible = summary.reason.raw().matches("경고-").count();
    assert!(
        summary
            .reason
            .raw()
            .ends_with(&format!("(+{} more)", 100 - visible))
    );
    ledger
        .disable_route("demo", Transport::Private, "new restriction")
        .unwrap();
    let next = current();
    assert!(next.changed_ms > summary.changed_ms);
    assert!(
        next.reason
            .raw()
            .ends_with(&format!("(+{} more)", 101 - visible))
    );
    assert!(!enable(&ledger, &summary));
}

#[test]
fn direct_disable_is_idempotent_only_for_an_identical_signal() {
    let ledger = Ledger::open(std::path::Path::new(":memory:")).unwrap();
    let block = || {
        ledger
            .route_block("demo", Transport::Private)
            .unwrap()
            .unwrap()
    };
    ledger
        .disable_route("demo", Transport::Private, "original")
        .unwrap();
    let first = block();
    ledger
        .disable_route("demo", Transport::Private, "original")
        .unwrap();
    assert_eq!(block(), first);
    ledger
        .disable_route("demo", Transport::Private, "later")
        .unwrap();
    let combined = block();
    assert_eq!(combined.reason, "original; later");
    assert!(combined.changed_ms > first.changed_ms);
    assert!(!enable(&ledger, &first));
    assert!(enable(&ledger, &combined));
    ledger
        .disable_route("demo", Transport::Private, "new")
        .unwrap();
    assert_eq!(block().reason, "new");
    assert!(block().changed_ms > first.changed_ms);
}
