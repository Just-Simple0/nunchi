use super::*;
use nunchi_providers::keychain::StoreError;
use std::fs::TryLockError;
use std::sync::Barrier;

struct RacingStore {
    inner: Arc<MemoryStore>,
    lock: PathBuf,
    readers: Barrier,
}

impl SecretStore for RacingStore {
    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        let snapshot = self.inner.get(account)?;
        if account.starts_with("bootstrap-") {
            // Only unlocked readers can rendezvous: a real exclusive lock keeps the second out.
            let probe = File::open(&self.lock).unwrap();
            match probe.try_lock_shared() {
                Ok(()) => {
                    self.readers.wait();
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(err)) => panic!("lock probe failed: {err}"),
            }
        }
        Ok(snapshot)
    }

    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        self.inner.delete(account)?;
        Ok(true)
    }

    fn create(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.inner.create(account, value)
    }

    fn set(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.inner.set(account, value)
    }
}

#[test]
fn independent_consumers_share_the_file_lock_and_only_one_gets_the_token() {
    let home = tempfile::tempdir().unwrap();
    let lock = home.path().join("inbox.lock");
    File::create(&lock).unwrap();
    let inner = Arc::new(MemoryStore::default());
    let issuer = Token::new("alpha".into(), inner.clone()).unwrap();
    let value = issuer.issue(false, false).unwrap();
    let url = issuer.issue(false, true).unwrap();
    let code = url.strip_prefix("/v1/bootstrap/").unwrap();
    let store = Arc::new(RacingStore {
        inner,
        lock,
        readers: Barrier::new(2),
    });
    let start = Barrier::new(2);
    let consume = || {
        let mut token = Token::new("alpha".into(), store.clone()).unwrap();
        token.lock = Some(store.lock.clone());
        start.wait();
        token.consume(code).unwrap()
    };
    let (a, b) = std::thread::scope(|scope| {
        let first = scope.spawn(consume);
        let second = scope.spawn(consume);
        (first.join().unwrap(), second.join().unwrap())
    });
    assert_eq!(usize::from(a.is_some()) + usize::from(b.is_some()), 1);
    assert!(a.xor(b).as_ref() == Some(&value));
}
