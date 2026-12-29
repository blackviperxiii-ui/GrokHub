use super::*;

fn dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "grokhub-shell-route-mode-{tag}-{}-{}",
        std::process::id(),
        nyx_core::now_ms()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).expect("temp dir");
    d
}

#[test]
fn set_persists_always_local_and_view_reads_it() {
    let d = dir("set");
    let view = set(&d, "always_local").unwrap();
    assert_eq!(
        view.mode,
        nyx_agent::route::route_mode::RouteMode::AlwaysLocal
    );
    let again = super::view(&d);
    assert_eq!(
        again.mode,
        nyx_agent::route::route_mode::RouteMode::AlwaysLocal
    );
}

#[test]
fn retry_frontier_writes_the_override_event() {
    let d = dir("override");
    note_override(&d, "chat-1", "retry_frontier").unwrap();
    let log = std::fs::read_to_string(d.join("local/user_override.jsonl")).unwrap();
    assert!(log.contains("\"user_override\":\"retry_frontier\""));
    assert!(log.contains("\"action\":\"retry_frontier\""));
    assert!(log.contains("\"conversation\":\"chat-1\""));
}
