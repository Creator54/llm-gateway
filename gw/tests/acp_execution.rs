use gw::acp::{Limits, Registry};
use serde_json::json;
use std::time::{Duration, Instant};

#[test]
fn tool_result_is_owned_and_consumed_at_most_once() {
    let now = Instant::now();
    let mut r = Registry::new(Limits::default()).unwrap();
    let id = r.open("caller", "kiro-cli", "work", now).unwrap();
    r.start("caller", &id, now).unwrap();
    let tool = r
        .wait_tool("caller", &id, "read", json!({"path":"fixture"}), now)
        .unwrap();
    assert!(r.accept("foreign", &tool, json!("ok"), now).is_err());
    let resumed = r.accept("caller", &tool, json!("ok"), now).unwrap();
    assert_eq!(resumed.conversation, id);
    assert!(r.accept("caller", &tool, json!("ok"), now).is_err());
    r.complete("caller", &id, now).unwrap();
    r.start("caller", &id, now).unwrap();
    assert!(r.open("caller", "kiro-cli", "work", now).is_err());
}

#[test]
fn expiry_and_unknown_outcome_never_resume_or_release_profile_early() {
    let now = Instant::now();
    let limits = Limits {
        tool_wait: Duration::from_secs(1),
        ..Limits::default()
    };
    let mut r = Registry::new(limits).unwrap();
    let id = r.open("caller", "agy-cli", "personal", now).unwrap();
    r.start("caller", &id, now).unwrap();
    let tool = r.wait_tool("caller", &id, "write", json!({}), now).unwrap();
    assert!(r
        .accept("caller", &tool, json!(null), now + Duration::from_secs(2))
        .is_err());
    assert!(r.open("other", "agy-cli", "personal", now).is_err());
    r.reaped("caller", &id).unwrap();
    r.open("other", "agy-cli", "personal", now).unwrap();
    assert!(r.accept("caller", &tool, json!(null), now).is_err());
}

#[test]
fn limits_and_illegal_transitions_fail_closed() {
    let now = Instant::now();
    let mut r = Registry::new(Limits {
        conversations: 1,
        result_bytes: 8,
        ..Limits::default()
    })
    .unwrap();
    let id = r.open("caller", "kiro-cli", "one", now).unwrap();
    assert!(r.open("caller", "kiro-cli", "two", now).is_err());
    assert!(r.wait_tool("caller", &id, "read", json!({}), now).is_err());
    r.start("caller", &id, now).unwrap();
    let tool = r.wait_tool("caller", &id, "read", json!({}), now).unwrap();
    assert!(r
        .accept("caller", &tool, json!("too much data"), now)
        .is_err());
    r.accept("caller", &tool, json!(0), now).unwrap();
    r.unknown("caller", &id).unwrap();
    assert!(r.complete("caller", &id, now).is_err());
    assert!(r.start("caller", &id, now).is_err());
}
