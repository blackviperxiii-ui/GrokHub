//! Paired, deterministic smoke evaluation through the normal Chat loop.
//! A scripted line picker and answer oracle stand in for providers; this evaluates
//! evidence transport and byte counts, not real model quality, pricing or latency.
use super::*;
use std::time::Instant;

struct AnswerOracle<'a> {
    facts: &'a [&'a str],
    result: Mutex<(usize, usize)>,
}

impl ModelClient for AnswerOracle<'_> {
    fn stream(
        &self,
        req: &ResponsesRequest,
        _: &CancelToken,
        sink: &mut dyn FnMut(StreamEvent),
    ) -> Result<crate::TurnOutput, ClientError> {
        let (wire, _) = crate::route::live::last_user_text(&req.input);
        let answer = self
            .facts
            .iter()
            .filter(|fact| wire.contains(**fact))
            .copied()
            .collect::<Vec<_>>();
        let mut result = self.result.lock().unwrap();
        assert_eq!(result.0, 0, "only one final answer request is expected");
        *result = (wire.len(), answer.len());
        let text = answer.join("; ");
        sink(StreamEvent::TextDelta(text.clone()));
        Ok(crate::TurnOutput {
            text,
            ..Default::default()
        })
    }
}

#[test]
fn multi_document_hybrid_paired_fixture_evaluation() {
    for (label, directive, facts) in [
        (
            "transit-comparison",
            "Compare these sources",
            &[
                "Weekend service added 14 departures",
                "Weekday trips fell by 8",
            ][..],
        ),
        (
            "museum-synthesis",
            "Synthesize these documents",
            &[
                "The textile gallery opens on Tuesday",
                "Photography is allowed without flash",
                "The west entrance closes at five",
            ][..],
        ),
    ] {
        let mut ask = format!("{directive}:\n");
        for (doc, fact) in facts.iter().enumerate() {
            ask.push_str(&format!("Document {}:\n", doc + 1));
            for line in 0..18 {
                let record = if line == 7 {
                    *fact
                } else {
                    "Staff reviewed the ordinary monthly records before writing the visitor report"
                };
                ask.push_str(&format!("Review note {}: {record}.\n", line + 1));
            }
        }
        ask.pop(); // Remove the final newline, as in a submitted Chat message.
        for mode in ["cloud-only", "hybrid"] {
            let cloud_only = mode == "cloud-only";
            let tag = format!("paired-eval-{label}-{mode}");
            let dir = workspace(&tag);
            let _cfg = crate::perm::ConfigGuard::set(&dir);
            let conv = (0..)
                .map(|i| format!("{tag}-{i}"))
                .find(|id| crate::route::guard::in_holdout(id) == cloud_only)
                .expect("matching evaluation session");
            crate::code_guard::set_chat_only(&conv, true);
            let steps = if cloud_only {
                vec![]
            } else {
                // Simulate a weak picker missing the two numeric findings.
                // Required-evidence preservation must recover them.
                let ids = if facts.len() == 2 {
                    "[1,7,13,18]"
                } else {
                    "[1,8,13,18]"
                };
                vec![Some(ids); facts.len()]
            };
            let stub = crate::route::hybrid::summary::WorkerStub::install_steps(steps);
            let oracle = AnswerOracle {
                facts,
                result: Mutex::new((0, 0)),
            };
            let started = Instant::now();
            let (out, history, _) = run_asked(&oracle, &dir, &conv, &ask);
            let elapsed = started.elapsed();
            crate::code_guard::set_chat_only(&conv, false);
            let (sent_bytes, covered) = *oracle.result.lock().unwrap();
            eprintln!(
                "fixture={label} mode={mode} coverage={covered}/{} original_bytes={} cloud_user_text_bytes={sent_bytes} elapsed_us={}",
                facts.len(),
                ask.len(),
                elapsed.as_micros()
            );
            assert_eq!(out.stop, StopReason::EndTurn, "{label}: {mode}");
            assert_eq!(covered, facts.len(), "{label}: {mode}");
            if cloud_only {
                assert_eq!(stub.calls(), 0);
                assert_eq!(sent_bytes, ask.len());
            } else {
                assert_eq!(stub.calls(), facts.len());
                assert!(sent_bytes < ask.len());
            }
            let (stored, _) = crate::route::live::last_user_text(&history);
            assert_eq!(stored, ask);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
