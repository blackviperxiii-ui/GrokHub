//! Transient retry + span recording for structured tool errors (AC-3).

use crate::harness::{append_span, read_spans, AccessMode, Span};
use crate::tools::{retry_transient_once, ToolErrorKind, ToolOutput, TRANSIENT_TOOL_BACKOFF};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[test]
fn transient_retry_and_deterministic_both_appear_in_spans() {
    let dir = crate::harness::test_dir("tool-err-span");
    let session = "chat-kind";

    let write = |kind: ToolErrorKind, retried: bool| {
        let result = if retried {
            format!("failed:{}:retried", kind.as_str())
        } else {
            format!("failed:{}", kind.as_str())
        };
        let span = Span::soft_allow(
            session,
            "web_fetch",
            r#"{"url":"https://example.com"}"#,
            &result,
            kind.as_str(),
            AccessMode::Supervised,
            "native",
        )
        .on_path("E");
        append_span(&dir, &span).unwrap();
    };

    // Deterministic: one span, no redo.
    let det = ToolErrorKind::NotFound;
    write(det, false);
    let hits = AtomicUsize::new(0);
    let first = ToolOutput::err_kind("gone", det, "Check the path.");
    let (_out, retried) = retry_transient_once(first, || {
        hits.fetch_add(1, Ordering::SeqCst);
        ToolOutput::ok("nope")
    });
    assert!(!retried);
    assert_eq!(hits.load(Ordering::SeqCst), 0);

    // Transient: span before and after a wait + redo.
    let kind = ToolErrorKind::Transient;
    write(kind, false);
    let started = Instant::now();
    let first = ToolOutput::err_kind("flaky", kind, "Wait briefly.");
    let (out, retried) = retry_transient_once(first, || {
        write(kind, true);
        ToolOutput::ok("ok")
    });
    assert!(retried);
    assert!(!out.failed);
    assert!(
        started.elapsed()
            >= TRANSIENT_TOOL_BACKOFF.saturating_sub(std::time::Duration::from_millis(5))
    );

    let spans = read_spans(&dir, session).unwrap();
    let results: Vec<_> = spans.iter().map(|s| s.result.as_str()).collect();
    assert!(
        results.contains(&"failed:not_found"),
        "missing deterministic span: {results:?}"
    );
    assert!(
        results.contains(&"failed:transient"),
        "missing first transient span: {results:?}"
    );
    assert!(
        results.contains(&"failed:transient:retried"),
        "missing retried span: {results:?}"
    );
}
