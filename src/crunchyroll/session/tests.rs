use std::sync::Mutex;

use super::*;
use crate::test_support::{Answer, Seen, StandIn};

const GRANT: &str = r#"{"access_token":"account","refresh_token":"rotated","expires_in":300,"token_type":"Bearer","account_id":"acct","country":"US"}"#;
const RETIRED: &str =
    r#"{"code":"auth.obtain_access_token.client_inactive","error":"invalid_client"}"#;
const PROFILES: &str = r#"{"profiles":[
    {"username":"other","profile_id":"p1"},
    {"username":"viewer","profile_id":"p2","is_selected":true,"can_switch":null,
     "preferred_content_audio_language":"en-US","preferred_content_subtitle_language":"de-DE"}]}"#;

/// Answers for an account in good order, for whatever a test does not answer itself.
fn account(request: &Seen) -> Answer {
    match request.path.as_str() {
        "/auth/v1/token" if request.form()["grant_type"] == "client_id" => {
            Answer::ok(r#"{"access_token":"visitor","expires_in":300}"#)
        }
        "/auth/v1/token" => Answer::ok(GRANT),
        "/accounts/v1/me/multiprofile" => Answer::ok(PROFILES),
        "/subs/v3/subscriptions/acct" => {
            Answer::ok(r#"{"subscription_products":[{"tier":"fan"}]}"#)
        }
        _ => Answer::missing(),
    }
}

fn is_renewal(request: &Seen) -> bool {
    request.path == "/auth/v1/token" && request.form()["grant_type"] == "refresh_token"
}

fn save(service: &StandIn, expires_in_minutes: i64) {
    let token = Token {
        access_token: "old".into(),
        refresh_token: "saved".into(),
        account_id: "acct".into(),
        device_id: "dev".into(),
        expires: Local::now() + TimeDelta::minutes(expires_in_minutes),
        ..Token::default()
    };
    save_token(&service.config.get(), &token);
}

fn token_file(service: &StandIn) -> PathBuf {
    service.dir.path().join("token_tv.json")
}

#[tokio::test]
async fn a_fresh_sign_in_is_used_until_it_needs_renewing() {
    let service = StandIn::new(account);
    save(&service, 30);
    let session = service.session();
    for _ in 0..3 {
        assert_eq!(session.account().await.unwrap().access_token, "old");
    }
    assert!(!service.seen().iter().any(is_renewal));
    assert_eq!(session.status().profile.unwrap().username, "viewer");
    assert_eq!(session.status().premium, Some(true));
    assert_eq!(session.viewer(), "acct|p2|");

    assert!(session.renew(true).await);
    assert_eq!(session.catalog_token().await.unwrap(), "account");
    let saved = std::fs::read_to_string(token_file(&service)).unwrap();
    assert!(saved.contains("rotated") && saved.contains("\"dev\""));
}

#[tokio::test]
async fn a_retired_client_is_updated_without_losing_the_session() {
    let service = StandIn::new(|request| match request.host.as_str() {
        "codeberg.org" => Answer::ok(
            r#"[{"type":"tv","version_name":"99.0.0","version_code":"1","Authorization":"Basic new"}]"#,
        ),
        _ if is_renewal(request) && request.header("authorization") != "Basic new" => {
            Answer::new(401, RETIRED)
        }
        _ => account(request),
    });
    save(&service, -1);
    let session = service.session();
    let account = session.account().await.unwrap();
    assert_eq!(account.access_token, "account");
    assert_eq!(account.client.authorization, "Basic new");
    assert_eq!(
        service
            .seen()
            .iter()
            .filter(|request| is_renewal(request))
            .count(),
        2
    );
}

#[tokio::test]
async fn after_a_failed_renewal_the_session_is_kept_and_visitors_can_browse() {
    let service = StandIn::new(|request| {
        if is_renewal(request) {
            Answer::new(503, "")
        } else {
            account(request)
        }
    });
    save(&service, -1);
    let before = std::fs::read(token_file(&service)).unwrap();
    let session = service.session();
    for _ in 0..4 {
        assert_eq!(session.catalog_token().await.unwrap(), "visitor");
        assert!(session.account().await.is_none());
    }
    assert_eq!(service.seen().len(), 2, "one renewal and one visitor");
    assert!(session.status().error.unwrap().contains("503"));
    assert_eq!(session.viewer(), "");
    assert_eq!(std::fs::read(token_file(&service)).unwrap(), before);

    session.renewing.lock().await.next = None;
    assert!(!session.renew(false).await);
    let attempts = session.renewing.lock().await;
    let wait = attempts.next.unwrap() - Instant::now();
    assert!(wait > Duration::from_secs(100) && wait <= Duration::from_secs(120));
}

/// The stand-in blocks a thread while it answers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_renewal_that_nobody_waits_for_is_not_lost() {
    let valid = Mutex::new("saved".to_owned());
    let service = StandIn::new(move |request| {
        if !is_renewal(request) {
            return account(request);
        }
        let mut valid = valid.lock().unwrap();
        if request.form()["refresh_token"] != *valid {
            return Answer::new(400, r#"{"error":"invalid_grant"}"#);
        }
        *valid = "rotated".into();
        std::thread::sleep(Duration::from_millis(300));
        Answer::ok(GRANT)
    });
    save(&service, -1);
    let session = service.session();
    let left = tokio::time::timeout(Duration::from_millis(100), session.renew(false)).await;
    assert!(left.is_err(), "the answer came too early for this test");
    session.settle().await;
    let saved = std::fs::read_to_string(token_file(&service)).unwrap();
    assert!(saved.contains("rotated"));
    assert!(session.renew(true).await);
}

#[tokio::test]
async fn a_subscription_that_was_known_stays_until_crunchyroll_answers() {
    let status = Arc::new(Mutex::new(500));
    let answers = status.clone();
    let service = StandIn::new(move |request| match request.path.as_str() {
        "/subs/v3/subscriptions/acct" => match *answers.lock().unwrap() {
            200 => account(request),
            status => Answer::new(status, ""),
        },
        _ => account(request),
    });
    save(&service, 30);
    let session = service.session();
    let premium = |answer: u16| {
        *status.lock().unwrap() = answer;
        let session = session.clone();
        async move {
            assert!(session.account().await.is_some());
            session.load_profiles().await;
            session.status().premium
        }
    };
    assert_eq!(premium(500).await, None);
    assert_eq!(premium(200).await, Some(true));
    assert_eq!(premium(500).await, Some(true));
    assert_eq!(premium(404).await, Some(false));
}

#[tokio::test]
async fn a_session_that_was_ended_is_dropped() {
    let service = StandIn::new(|request| {
        if is_renewal(request) {
            Answer::new(400, r#"{"error":"invalid_grant"}"#)
        } else {
            account(request)
        }
    });
    save(&service, -1);
    let session = service.session();
    assert_eq!(session.catalog_token().await.unwrap(), "visitor");
    assert!(session.status().error.is_none() && session.status().profile.is_none());
    assert!(!token_file(&service).exists());
}

#[tokio::test]
async fn signing_in_saves_the_session_and_follows_the_profile_languages() {
    let service = StandIn::new(account);
    let session = service.session();
    session
        .sign_in("user@example.test", "test-password")
        .await
        .unwrap();
    assert_eq!(session.account().await.unwrap().account_id, "acct");
    let config = service.config.get();
    assert_eq!(config.download.default_audio, "en-US");
    assert_eq!(config.download.soft_subs, ["de-DE"]);

    session.sign_out().await;
    assert!(session.account().await.is_none());
    assert!(!token_file(&service).exists());
}

#[tokio::test]
async fn switching_the_profile_sends_only_what_crunchyroll_accepts() {
    let service = StandIn::new(account);
    save(&service, 30);
    let session = service.session();
    session.switch_profile("p1", Some(" 1234 ")).await.unwrap();
    let request = service.seen().remove(0);
    assert_eq!(request.header("cookie"), "etp_rt=saved");
    let form = request.form();
    assert_eq!(
        (form["profile_id"].as_str(), form["profile_pin"].as_str()),
        ("p1", "1234")
    );
    assert!(!form.contains_key("scope"));
}

#[tokio::test]
async fn another_kind_of_device_uses_its_own_sign_in() {
    let service = StandIn::new(account);
    save(&service, 30);
    let session = service.session();
    let change_to = |endpoint: &str| {
        let before = service.config.get();
        let change = |config: &mut Config| {
            config.crunchyroll.stream_endpoint.endpoint = endpoint.into();
            Ok(())
        };
        service.config.update(change).unwrap();
        before
    };
    session.apply_settings(&change_to("android/phone")).await;
    assert!(session.account().await.is_none());
    assert!(token_file(&service).exists());
    session.apply_settings(&change_to("tv/android_tv")).await;
    assert_eq!(session.account().await.unwrap().access_token, "old");
}

#[test]
fn sign_in_files_of_the_earlier_app_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        token_file: dir.path().join("token.json").to_string_lossy().into_owned(),
        ..Config::default()
    };
    let write = |content| std::fs::write(token_path(&config), content).unwrap();
    write(
        r#"{"access_token":"a","refresh_token":"r","expires_in":300,"token_type":"Bearer","scope":null,"country":"US","account_id":"acct","profile_id":"p","device_id":"d","expires":"2099-12-26T17:00:00.1234567-05:00"}"#,
    );
    assert!(read_token(&config).unwrap().is_fresh());
    write(
        r#"{"access_token":null,"refresh_token":"r","account_id":"acct","expires":"0001-01-01T00:00:00"}"#,
    );
    assert!(!read_token(&config).unwrap().is_fresh());
    write(
        r#"{"access_token":"guest","refresh_token":null,"account_id":null,"expires":"2099-12-26T17:00:00Z"}"#,
    );
    assert_eq!(read_token(&config), None);
}

#[test]
fn profile_languages_replace_only_what_nobody_chose() {
    let profile = |id: &str| Profile {
        profile_id: id.into(),
        preferred_content_audio_language: "en-US".into(),
        preferred_content_subtitle_language: "de-DE".into(),
        ..Profile::default()
    };
    let mut config = Config::default();
    config.crunchyroll.last_synced_profile_id = "a".into();
    config.download.default_audio = "ko-KR".into();
    config.download.soft_subs = vec!["fr-FR".into()];
    assert!(use_profile_languages(&mut config, &profile("a")));
    assert_eq!(config.download.default_audio, "ko-KR");
    assert_eq!(config.download.dub_languages, ["en-US"]);
    assert_eq!(config.download.soft_subs, ["fr-FR"]);
    assert!(!use_profile_languages(&mut config, &profile("a")));

    assert!(use_profile_languages(&mut config, &profile("b")));
    assert_eq!(config.download.default_audio, "en-US");
    assert_eq!(config.download.soft_subs, ["de-DE"]);

    config.download.sync_defaults_from_profile = false;
    assert!(!use_profile_languages(&mut config, &profile("c")));
}
