//! Tests moved out of ah-core (#848 step 15): they reach layers above core (telemetry, checks), so they run against the facade.
use ah_engine::defaults;
use ah_engine::metrics::*;
use ah_engine::reqenv::RequestEnv;

#[test]
fn a_shared_count_carries_its_labels_in_the_registered_order() {
    use ah_engine::telemetry::emit;
    ah_engine::init();
    emit::take_queued();
    // delivery_funnel registers check, model, project, stage; the call site names them in another order
    bump_shared("delivery_funnel", &[("stage", "sent"), ("project", "p"), ("model", "m"), ("check", "c")]);
    let evs = emit::take_queued();
    assert_eq!(evs.len(), 1, "{evs:?}");
    let mut m = Metrics::default();
    assert!(add_from_event(&mut m, evs[0].h.as_str(), evs[0].e.as_str(), evs[0].ib));
    assert_eq!(m.counter("delivery_funnel", &[("check", "c"), ("model", "m"), ("project", "p"), ("stage", "sent")]), 1);
}


#[test]
fn the_sender_pid_comes_from_the_daemon_never_from_the_client() {
    let key = defaults::text("request_env.peer_pid_key");
    // a client that writes the name itself is dropped by the allowlist
    let sent = RequestEnv::from_pairs([("HOME", "/h"), (key, "4242")]);
    assert_eq!(sent.get(key), None);
    assert!(!ah_engine::checks::git::util::Settings::from_env(&sent).env.contains_key(key), "no sender: a one-shot check starts at itself");
    // the daemon's socket peer reaches the checks under it
    let st = ah_engine::checks::git::util::Settings::from_env(&sent.with_peer_pid(Some(77)));
    assert_eq!(st.env.get(key).map(String::as_str), Some("77"));
}

