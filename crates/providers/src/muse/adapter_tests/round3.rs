use super::*;
use crate::keychain::StoreError;
use nunchi_core::{
    Error,
    ipc::{Client, Server},
    ledger_path,
    model::BlockSource,
    socket_path,
};
use tokio::sync::oneshot;

struct PausedStore {
    inner: Arc<MemoryStore>,
    pause: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl SecretStore for PausedStore {
    fn create(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.inner.create(account, value)
    }

    fn get(&self, account: &str) -> Result<Option<String>, StoreError> {
        let value = self.inner.get(account)?;
        if let Some(pause) = self.pause.lock().unwrap().take() {
            pause();
        }
        Ok(value)
    }

    fn set(&self, account: &str, value: &str) -> Result<(), StoreError> {
        self.inner.set(account, value)
    }

    fn delete(&self, account: &str) -> Result<bool, StoreError> {
        self.inner.delete(account)
    }
}

#[tokio::test]
async fn confirmed_block_during_keychain_read_prevents_upgrade_and_post() {
    for before_upgrade in [false, true] {
        for memory in [false, true] {
            let mut rig = Rig::new("").await;
            let home = rig.home.path();
            let path = ledger_path(home);
            let store = Arc::new(PausedStore {
                inner: rig.store.clone(),
                pause: Mutex::new(None),
            });
            let settings = rig.muse.queue.lock().await.settings.clone();
            let muse = Arc::new(Muse::new(settings, store.clone(), home));
            rig.hub = Arc::new(Hub::new(Ledger::open(&path).unwrap(), vec![muse]).unwrap());
            if memory {
                rusqlite::Connection::open(&path)
                    .unwrap()
                    .execute_batch(
                        "CREATE TRIGGER reject_block BEFORE INSERT ON routes
                     BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
                    )
                    .unwrap();
            }
            let server = Server::bind(&socket_path(home)).await.unwrap();
            let client = Client::new(socket_path(home));
            let (stop, shutdown) = oneshot::channel();
            let (entered, lookup) = oneshot::channel();
            let (resume, released) = oneshot::channel();
            let mut pause: Option<Box<dyn FnOnce() + Send>> = Some(Box::new(move || {
                entered.send(()).unwrap();
                released.blocking_recv().unwrap();
            }));
            if before_upgrade {
                let gate = store.clone();
                let next = pause.take();
                rig.backend.lock().unwrap().on_hatch = Some(Box::new(move || {
                    *gate.pause.lock().unwrap() = next;
                }));
            }
            let block = async {
                lookup.await.unwrap();
                let route = client.disable_route("muse", "warning").await.unwrap();
                assert_eq!(
                    route.disabled.unwrap().source,
                    if memory {
                        BlockSource::Marker
                    } else {
                        BlockSource::Ledger
                    }
                );
                resume.send(()).unwrap();
            };
            let task = async {
                let mut posts = 0;
                let result = rig
                    .run(|path, b| {
                        if path == "/chat/history?limit=1" {
                            *store.pause.lock().unwrap() = pause.take();
                        }
                        if path == "/chat/stream" {
                            posts += 1
                        }
                        normal(path, b)
                    })
                    .await;
                stop.send(()).unwrap();
                assert_eq!(posts, 0);
                assert_eq!(
                    rig.fake.upgrades.lock().unwrap().len(),
                    usize::from(!before_upgrade)
                );
                assert!(result.error.unwrap().raw().contains("disabled"));
                assert!(
                    !rig.events()
                        .await
                        .iter()
                        .any(|(kind, _)| *kind == EventKind::Delivered)
                );
            };
            let running = server.run(rig.hub.clone(), async { shutdown.await.unwrap() });
            tokio::time::timeout(super::super::tests::LIMIT, async {
                let (result, (), ()) = tokio::join!(running, block, task);
                result.unwrap();
            })
            .await
            .unwrap();
        }
    }
}

#[tokio::test]
async fn unregistered_login_block_reaches_next_registered_daemon() {
    let rig = Rig::new("").await;
    let home = rig.home.path();
    let ledger = || Ledger::open(&ledger_path(home)).unwrap();
    let daemon = Arc::new(Hub::new(ledger(), vec![Arc::new(crate::Echo)]).unwrap());
    let server = Server::bind(&socket_path(home)).await.unwrap();
    let (stop, shutdown) = oneshot::channel();
    let scenario = async {
        rig.backend.lock().unwrap().fail = Some((403, String::new()));
        let login = rig.muse.queue.lock().await;
        let error = login
            .save("hatch_sess=second-cookie", None)
            .await
            .unwrap_err();
        assert_eq!(error.kind, "forbidden");
        stop.send(()).unwrap();
    };
    let running = server.run(daemon, async { shutdown.await.unwrap() });
    super::super::tests::paired(running, scenario)
        .await
        .0
        .unwrap();
    let restarted = Hub::new(ledger(), vec![rig.muse.clone()]).unwrap();
    assert!(matches!(
        restarted.submit("muse", "probe").await,
        Err(Error::RouteDisabled { .. })
    ));
    let block = restarted
        .routes()
        .await
        .unwrap()
        .remove(0)
        .disabled
        .unwrap();
    assert_eq!(block.reason, "forbidden: HTTP 403");
    assert_eq!(block.source, BlockSource::Ledger);
    assert!(rig.fake.upgrades.lock().unwrap().is_empty());
}
