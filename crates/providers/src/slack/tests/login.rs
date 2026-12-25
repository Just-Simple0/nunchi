use super::*;
use crate::slack::login::{forget, login, logout_from, save};

async fn attempt(fake: &Fake, token: &str, body: Value) -> (Result<String, String>, usize) {
    let calls = Arc::new(Mutex::new(0));
    let seen = Arc::clone(&calls);
    let router = Router::new().route(
        "/api/auth.test",
        post(async move || {
            *seen.lock().unwrap() += 1;
            Json(body)
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let settings = settings(&format!(
        "base_url='http://{}'",
        listener.local_addr().unwrap()
    ));
    let result = tokio::select! {
        result = save(std::slice::from_ref(&settings), token, fake.store.clone(), fake.home.path()) => result,
        result = axum::serve(listener, router) => panic!("server stopped: {result:?}"),
    };
    let account = token_account(fake.home.path(), &settings.base).unwrap();
    let stored = fake.store.get(&account).unwrap();
    assert_eq!(stored.is_some(), result.is_ok());
    let calls = *calls.lock().unwrap();
    (
        result
            .map(|_| stored.unwrap())
            .map_err(|err| err.to_string()),
        calls,
    )
}

fn identity(user_id: &str) -> Value {
    json!({"ok": true, "team": "T", "user": "nunchi", "user_id": user_id, "bot_id": "B0NUNCHI01"})
}

#[tokio::test]
async fn only_a_bot_token_slack_accepts_is_stored() {
    let fake = Fake::new().await;
    for token in ["", "xoxb-", "xoxp-1-a", "xapp-1-a", "xoxb-1 a", "xoxb-1\"a"] {
        let (result, calls) = attempt(&fake, token, identity("U0NUNCHI01")).await;
        assert!(result.is_err(), "{token}");
        assert_eq!(calls, 0);
    }
    let refused = json!({"ok": false, "error": "invalid_auth"});
    let (result, calls) = attempt(&fake, TOKEN, refused).await;
    assert!(!result.unwrap_err().contains(TOKEN));
    assert_eq!(calls, 1);
    // The configured assistant must not be the bot itself: it would never see an answer.
    assert!(attempt(&fake, TOKEN, identity(DOT)).await.0.is_err());
    let (result, _) = attempt(&fake, &format!(" {TOKEN} "), identity("U0NUNCHI01")).await;
    assert_eq!(result.unwrap(), TOKEN);
}

#[tokio::test]
async fn test_servers_and_homes_never_share_the_production_token() {
    let fake = Fake::new().await;
    let other = tempfile::tempdir().unwrap();
    let production = settings("").base;
    let account = |home: &Path, base| token_account(home, base).unwrap();
    let ours = account(fake.home.path(), &production);
    assert!(ours.starts_with("slack-bot@"));
    assert_ne!(ours, account(fake.home.path(), &fake.settings.base));
    assert_ne!(ours, account(other.path(), &production));
}

#[tokio::test]
async fn logout_deletes_the_production_token_even_when_a_test_server_is_configured() {
    let fake = Fake::new().await;
    let home = fake.home.path();
    let production = token_account(home, &settings("").base).unwrap();
    let other_home =
        token_account(tempfile::tempdir().unwrap().path(), &settings("").base).unwrap();
    for account in [&production, &other_home] {
        fake.store.set(account, TOKEN).unwrap();
    }
    let agents = std::slice::from_ref(&fake.settings);
    assert!(forget(agents, &*fake.store, home).unwrap());
    let test_server = token_account(home, &fake.settings.base).unwrap();
    assert_eq!(fake.store.get(&production).unwrap(), None);
    assert_eq!(fake.store.get(&test_server).unwrap(), None);
    assert!(fake.store.get(&other_home).unwrap().is_some());
    assert!(!forget(agents, &*fake.store, home).unwrap());
}

#[tokio::test]
async fn logout_with_an_unreadable_config_deletes_the_real_token_but_does_not_claim_success() {
    let fake = Fake::new().await;
    let home = fake.home.path();
    let production = token_account(home, &settings("").base).unwrap();
    fake.store.set(&production, TOKEN).unwrap();
    std::fs::write(home.join("config.toml"), "[agents.dots").unwrap();
    // The second run finds nothing to delete and still cannot rule out a test server's token.
    for _ in 0..2 {
        let error = logout_from(fake.store.clone(), home).await.unwrap_err();
        assert!(error.to_string().contains("test server"), "{error}");
        assert_eq!(fake.store.get(&production).unwrap(), None);
    }
    std::fs::write(home.join("config.toml"), "").unwrap();
    logout_from(fake.store.clone(), home).await.unwrap();
}

#[tokio::test]
async fn logout_slack_deletes_this_homes_bot_tokens_and_nothing_else() {
    let fake = Fake::new().await;
    let home = fake.home.path();
    let config = format!("{CONFIG}base_url='{}'", fake.settings.base);
    std::fs::write(home.join("config.toml"), config).unwrap();
    let production = token_account(home, &settings("").base).unwrap();
    let test_server = token_account(home, &fake.settings.base).unwrap();
    let other_home =
        token_account(tempfile::tempdir().unwrap().path(), &settings("").base).unwrap();
    let kept = [other_home.as_str(), "pickle-session", "muse-session"];
    for account in kept.iter().copied().chain([production.as_str()]) {
        fake.store.set(account, TOKEN).unwrap();
    }
    // The second run has nothing left to delete and still succeeds.
    for _ in 0..2 {
        crate::logout_with("slack", home, fake.store.clone())
            .await
            .unwrap();
        for account in [&production, &test_server] {
            assert_eq!(fake.store.get(account).unwrap(), None);
        }
        for account in kept {
            assert!(fake.store.get(account).unwrap().is_some(), "{account}");
        }
    }
}

#[tokio::test]
async fn a_redirect_is_not_followed_with_the_bot_token() {
    let fake = Fake::new().await;
    let elsewhere = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = format!("http://{}/api/auth.test", elsewhere.local_addr().unwrap());
    let reached = Arc::new(Mutex::new(0));
    let count = reached.clone();
    let other = Router::new().fallback(async move || {
        *count.lock().unwrap() += 1;
        Json(identity("U0NUNCHI01"))
    });
    // 307 keeps the method and body, so a client that follows it repeats the whole call.
    let redirect = Router::new().route(
        "/api/auth.test",
        post(async move || (StatusCode::TEMPORARY_REDIRECT, [("location", target)])),
    );
    let client = Client::new(&fake.settings.base, TOKEN.into()).unwrap();
    let result = tokio::select! {
        result = client.identity() => result,
        result = axum::serve(fake.listener, redirect) => panic!("server stopped: {result:?}"),
        result = axum::serve(elsewhere, other) => panic!("server stopped: {result:?}"),
    };
    assert!(result.is_err());
    assert_eq!(*reached.lock().unwrap(), 0);
}

#[tokio::test]
async fn login_slack_never_repeats_its_arguments_in_the_error() {
    let home = tempfile::tempdir().unwrap();
    let option = format!("--{TOKEN}");
    for args in [
        vec![TOKEN],
        vec!["--token", TOKEN],
        vec![option.as_str()],
        vec!["extra", TOKEN],
    ] {
        let args: Vec<String> = args.into_iter().map(String::from).collect();
        let error = login(&args, home.path()).await.unwrap_err().to_string();
        assert!(!error.contains(TOKEN), "{error}");
    }
    // Pasted where the agent belongs.
    for result in [
        crate::login(TOKEN, &[], home.path()).await,
        crate::logout(TOKEN, home.path()).await,
    ] {
        let error = result.unwrap_err().to_string();
        assert!(error.starts_with("unsupported"), "{error}");
        assert!(!error.contains(TOKEN), "{error}");
    }
}

#[tokio::test]
async fn rate_limit_and_oversized_responses_are_classified() {
    for (status, body, expected) in [
        (429, String::new(), "try again in 7 seconds"),
        (
            200,
            json!({"ok": false, "error": "ratelimited"}).to_string(),
            "try again in 7 seconds",
        ),
        (200, "x".repeat((4 << 20) + 1), "response too large"),
        (
            200,
            json!({"ok": false, "error": "bad\ncode"}).to_string(),
            "invalid response",
        ),
    ] {
        let fake = Fake::new().await;
        let status = StatusCode::from_u16(status).unwrap();
        let router = Router::new().route(
            "/api/auth.test",
            post(async move || (status, [("retry-after", "7")], body)),
        );
        let client = Client::new(&fake.settings.base, TOKEN.into()).unwrap();
        let result = tokio::select! {
            result = client.identity() => result,
            result = axum::serve(fake.listener, router) => panic!("server stopped: {result:?}"),
        };
        let error = result.err().unwrap().to_string();
        assert!(error.contains(expected), "{error}");
    }
}
