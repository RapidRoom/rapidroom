use super::*;

fn test_session(server_url: &str) -> Arc<Session> {
    let settings = ImmichSettings {
        server_url: server_url.to_string(),
        ..Default::default()
    };
    Arc::new(Session {
        server: server_id(&settings),
        client: Arc::new(ImmichClient::new(server_url, "test-key").unwrap()),
        settings,
        cache_dir: PathBuf::new(),
    })
}

#[test]
fn settings_change_during_session_build_rejects_the_stale_session() {
    reset_session(false);
    let generation = SESSION_GENERATION.load(Ordering::Acquire);
    let stale = test_session("http://old.example");
    apply_settings(&ImmichSettings {
        server_url: "http://new.example".into(),
        ..Default::default()
    });

    assert!(cache_session(stale, generation).is_none());
    assert!(current_session().is_none());
    let generation = SESSION_GENERATION.load(Ordering::Acquire);
    let current = test_session("http://new.example");
    assert_eq!(
        cache_session(current, generation).unwrap().server,
        server_id(&ImmichSettings {
            server_url: "http://new.example".into(),
            ..Default::default()
        })
    );
    reset_session(false);
}
