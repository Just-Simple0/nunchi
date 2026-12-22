use super::*;
use crate::muse::auth::clean_cookie;

#[tokio::test]
async fn interrupted_auth_body_is_network_without_blocking() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let rig = Rig::new("").await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    rig.muse.queue.lock().await.settings.base = origin.parse().unwrap();
    let mut stored: Value =
        serde_json::from_str(&rig.store.get(&rig.account).unwrap().unwrap()).unwrap();
    stored["origin"] = json!(origin);
    rig.store
        .set(&format!("muse-session@{addr}"), &stored.to_string())
        .unwrap();
    let server = async {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 80\r\n\r\n{\"warning\":")
            .await
            .unwrap();
        stream.shutdown().await.unwrap();
    };
    let (done, ()) = super::super::tests::paired(run(&rig.hub), server).await;
    assert!(done.error.unwrap().starts_with("network:"));
    assert_eq!(rig.hub.routes().await.unwrap()[0].disabled, None);
}

#[test]
fn paste_keeps_only_one_nonempty_session_cookie() {
    assert_eq!(
        clean_cookie("Cookie: a=b; hatch_sess=x=y; ignored=1").unwrap(),
        "hatch_sess=x=y"
    );
    for raw in [
        "a=b",
        "hatch_sess=  ",
        "hatch_sess=x\r",
        "hatch_sess=x\n",
        "hatch_sess=x\0",
        "hatch_sess=x; hatch_sess=y",
    ] {
        assert!(clean_cookie(raw).is_err());
    }
}

#[tokio::test]
async fn login_validates_before_scoped_save_and_local_logout() {
    let rig = Rig::new("").await;
    let session = rig.muse.queue.lock().await;
    session.logout().await.unwrap();
    rig.backend.lock().unwrap().fail = Some((
        401,
        json!({"type":"hatchAdmissionInvalidated","reason":"session"}).to_string(),
    ));
    let raw = "cookie: ignored=1; hatch_sess=second-cookie";
    assert_eq!(
        session.save(raw, None).await.unwrap_err().kind,
        "login_required"
    );
    assert_eq!(rig.store.get(&rig.account).unwrap(), None);
    rig.backend.lock().unwrap().fail = None;
    session
        .save(raw, Some("test-browser".into()))
        .await
        .unwrap();
    let stored: Value =
        serde_json::from_str(&rig.store.get(&rig.account).unwrap().unwrap()).unwrap();
    assert_eq!(
        stored,
        json!({"cookie":"hatch_sess=second-cookie","user_agent":"test-browser","origin":session.settings.base.origin().ascii_serialization()})
    );
    assert_eq!(rig.count("/api/session"), 1);
    assert_eq!(rig.count("/api/hatch/token"), 0);
    assert_eq!(rig.store.get("muse-session").unwrap(), None);
    assert!(session.logout().await.unwrap());
    assert_eq!(rig.store.get(&rig.account).unwrap(), None);
}

#[tokio::test]
async fn wrong_origin_never_sends_and_new_login_invalidates_memory_cache() {
    let rig = Rig::new("").await;
    let mut session = rig.muse.queue.lock().await;
    session.begin().await.unwrap();
    session.begin().await.unwrap();
    assert_eq!(rig.count("/api/hatch/token"), 1);
    session
        .save("hatch_sess=second-cookie", None)
        .await
        .unwrap();
    session.begin().await.unwrap();
    assert_eq!(rig.count("/api/hatch/token"), 2);
    let raw = rig.store.get(&rig.account).unwrap().unwrap();
    rig.store
        .set(&rig.account, &raw.replace("127.0.0.1", "localhost"))
        .unwrap();
    assert!(
        session
            .begin()
            .await
            .unwrap_err()
            .to_string()
            .contains("different backend")
    );
    assert_eq!(rig.count("/api/auth/check"), 3);
}

#[tokio::test]
async fn missing_vm_retries_but_never_issues_a_token() {
    let rig = Rig::new("").await;
    rig.backend.lock().unwrap().vm_missing = true;
    let mut session = rig.muse.queue.lock().await;
    tokio::time::pause();
    // Real loopback I/O cannot wake a paused clock. Drive it in small ticks
    // instead of letting the runtime jump straight to the HTTP timeout.
    let error = tokio::select! {
        result = session.begin() => result.unwrap_err(),
        () = async {loop {tokio::time::advance(Duration::from_millis(1)).await}} => unreachable!(),
    };
    assert_eq!(error.kind, "vm_unavailable");
    assert!(rig.count("/api/session") > 1);
    assert_eq!(rig.count("/api/hatch/token"), 0);
}
