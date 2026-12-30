use super::*;
use serde_json::json;

/// 2026-11-07 12:00 UTC, and the midnight after it.
const NOON: u64 = 1_794_052_800_000;
const MIDNIGHT: u64 = 1_794_096_000_000;
const SEC: u64 = 1_000;

use Lane::{Background, Interactive};

fn read(used: u64, limit: u64) -> DayRead {
    DayRead {
        used,
        limit,
        remaining: limit - used,
    }
}

/// A budget the server has just described.
fn synced(used: u64, limit: u64, now: u64) -> FreeBudget {
    let mut b = FreeBudget::default();
    assert!(b.begin_sync(false, now));
    b.end_sync(Some(read(used, limit)), now);
    b
}

/// Send `n` requests from `from`, one a second, each answered at once.
fn send(b: &mut FreeBudget, n: u64, from: u64) {
    for i in 0..n {
        let id = from + i;
        assert_eq!(b.admit(id, Interactive, from + i * SEC), Verdict::Go);
        b.finish(id);
    }
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nyx-free-budget-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    d
}

#[test]
fn twenty_leave_in_a_minute_and_the_next_waits_for_the_oldest() {
    let mut b = synced(0, 1_000, NOON);
    // Sixteen as fast as they come, then three seconds apart.
    send(&mut b, 16, NOON);
    let at = NOON + 15 * SEC + 500;
    assert_eq!(
        b.admit(1, Interactive, at),
        Verdict::Wait {
            ms: 2_500,
            asked: false
        }
    );
    b.leave(1);
    for i in 0..4 {
        let at = NOON + 18 * SEC + i * 3 * SEC;
        assert_eq!(b.admit(100 + i, Interactive, at), Verdict::Go);
    }
    // Twenty are out. The first left at noon, so there is room at 12:01:00.
    let at = NOON + 40 * SEC;
    assert_eq!(b.snapshot(at).minute_used, 20);
    assert_eq!(
        b.admit(2, Interactive, at),
        Verdict::Wait {
            ms: 20 * SEC,
            asked: false
        }
    );
    assert_eq!(b.admit(2, Interactive, NOON + 60 * SEC), Verdict::Go);
    // One slot opened, not a fresh twenty.
    assert_eq!(
        b.admit(3, Interactive, NOON + 60 * SEC + 1),
        Verdict::Wait {
            ms: SEC - 1,
            asked: false
        }
    );
}

#[test]
fn background_work_waits_at_sixteen_while_messages_go() {
    let mut b = synced(0, 1_000, NOON);
    send(&mut b, 15, NOON);
    let at = NOON + 20 * SEC;
    assert_eq!(b.admit(1, Background, at), Verdict::Go);
    assert_eq!(
        b.admit(2, Background, at + 3 * SEC),
        Verdict::Wait {
            ms: 37 * SEC,
            asked: false
        }
    );
    assert_eq!(b.admit(3, Interactive, at + 3 * SEC), Verdict::Go);
}

#[test]
fn a_message_goes_before_background_work_that_waited_longer() {
    let mut b = synced(0, 1_000, NOON);
    b.note(
        Fault::Platform {
            reset_at_ms: Some(NOON + 2 * SEC),
            retry_after_ms: None,
        },
        NOON,
        250,
    );
    let asked = |ms| Verdict::Wait { ms, asked: true };
    assert_eq!(b.admit(1, Background, NOON), asked(2_250));
    assert_eq!(b.admit(2, Interactive, NOON + 500), asked(1_750));
    let open = NOON + 2_250;
    assert_eq!(
        b.admit(1, Background, open),
        Verdict::Wait {
            ms: 200,
            asked: false
        }
    );
    assert_eq!(b.admit(2, Interactive, open), Verdict::Go);
    assert_eq!(b.admit(1, Background, open + 200), Verdict::Go);
}

#[test]
fn a_waiter_that_left_or_went_quiet_holds_nobody_up_and_costs_nothing() {
    let mut b = synced(10, 50, NOON);
    let pause = Fault::Platform {
        reset_at_ms: None,
        retry_after_ms: Some(SEC),
    };
    b.note(pause, NOON, 0);
    assert!(matches!(
        b.admit(1, Interactive, NOON),
        Verdict::Wait { .. }
    ));
    assert!(matches!(
        b.admit(2, Interactive, NOON),
        Verdict::Wait { .. }
    ));
    // The first was stopped, the second's window was closed.
    b.leave(1);
    assert_eq!(
        b.admit(3, Interactive, NOON + 2 * SEC),
        Verdict::Wait {
            ms: 200,
            asked: false
        }
    );
    assert_eq!(b.admit(3, Interactive, NOON + 3 * SEC), Verdict::Go);
    assert_eq!(b.snapshot(NOON + 3 * SEC).used, 11);
}

#[test]
fn a_fifth_of_the_day_is_kept_for_messages() {
    let mut b = synced(39, 50, NOON);
    assert_eq!(b.reserve(), 10);
    assert_eq!(b.admit(1, Background, NOON), Verdict::Go);
    // Ten are left.
    assert_eq!(
        b.admit(2, Background, NOON),
        Verdict::Stop(FreeStop::Reserve)
    );
    assert_eq!(b.admit(3, Interactive, NOON), Verdict::Go);

    let mut b = synced(799, 1_000, NOON);
    assert_eq!(b.reserve(), 200);
    assert_eq!(b.admit(1, Background, NOON), Verdict::Go);
    assert_eq!(
        b.admit(2, Background, NOON),
        Verdict::Stop(FreeStop::Reserve)
    );
}

#[test]
fn the_day_is_fifty_until_the_server_says_its_limit() {
    let b = FreeBudget::default();
    let s = b.snapshot(NOON);
    assert_eq!((s.used, s.limit, s.known), (0, 50, false));
    let b = synced(37, 1_000, NOON);
    let s = b.snapshot(NOON);
    assert_eq!((s.used, s.limit, s.known), (37, 1_000, true));
    // The next day keeps the limit and forgets the count.
    let s = b.snapshot(MIDNIGHT);
    assert_eq!((s.used, s.limit, s.known), (0, 1_000, false));
}

#[test]
fn a_read_counts_what_it_may_have_missed() {
    let mut b = synced(5, 50, NOON);
    // One answered before the read, one still out, one sent after it was asked.
    assert_eq!(b.admit(1, Interactive, NOON + SEC), Verdict::Go);
    b.finish(1);
    assert_eq!(b.admit(2, Interactive, NOON + 2 * SEC), Verdict::Go);
    assert_eq!(b.snapshot(NOON + 2 * SEC).used, 7);
    assert!(b.begin_sync(false, NOON + 61 * SEC));
    assert_eq!(b.admit(3, Interactive, NOON + 62 * SEC), Verdict::Go);
    b.end_sync(Some(read(6, 50)), NOON + 63 * SEC);
    assert_eq!(b.snapshot(NOON + 63 * SEC).used, 8);
    // Once they are back, the server's number stands alone.
    b.finish(2);
    b.finish(3);
    assert!(b.begin_sync(false, NOON + 121 * SEC));
    b.end_sync(Some(read(8, 50)), NOON + 122 * SEC);
    assert_eq!(b.snapshot(NOON + 122 * SEC).used, 8);
}

#[test]
fn the_day_is_read_once_a_minute_and_at_once_after_an_error_one_at_a_time() {
    let mut b = FreeBudget::default();
    assert!(b.begin_sync(false, NOON));
    assert!(!b.begin_sync(true, NOON + 1), "one is under way");
    b.end_sync(Some(read(1, 50)), NOON + 2);
    assert!(!b.begin_sync(false, NOON + 59 * SEC));
    assert!(b.begin_sync(true, NOON + 59 * SEC));
    b.end_sync(None, NOON + 60 * SEC);
    assert_eq!(
        b.snapshot(NOON + 60 * SEC).used,
        1,
        "a failed read changes nothing"
    );
    assert!(b.begin_sync(false, NOON + 119 * SEC));
    // The window that asked was closed.
    assert!(!b.begin_sync(true, NOON + 148 * SEC));
    assert!(b.begin_sync(true, NOON + 149 * SEC));
}

#[test]
fn a_used_up_day_stops_everyone_until_midnight_utc() {
    let stop = Verdict::Stop(FreeStop::DailyCap { until_ms: MIDNIGHT });
    let mut b = synced(50, 50, NOON);
    assert_eq!(b.admit(1, Interactive, NOON), stop);
    assert_eq!(b.admit(2, Background, NOON), stop);
    assert_eq!(b.admit(1, Interactive, MIDNIGHT - 1), stop);
    assert_eq!(b.admit(1, Interactive, MIDNIGHT), Verdict::Go);

    // The server's word stands over a count that looks fine.
    let mut b = synced(12, 50, NOON);
    b.note(Fault::DailyCap, NOON, 0);
    // A count that lags behind the refusal doesn't lift it.
    assert!(b.begin_sync(true, NOON));
    b.end_sync(Some(read(13, 50)), NOON);
    assert_eq!(b.admit(1, Interactive, NOON), stop);
    let s = b.snapshot(NOON);
    assert_eq!((s.used, s.limit, s.daily_cap), (50, 50, true));
    // Credit was bought: the next read opens the day again.
    assert!(b.begin_sync(true, NOON + SEC));
    b.end_sync(Some(read(50, 1_000)), NOON + 2 * SEC);
    assert_eq!(b.admit(1, Interactive, NOON + 2 * SEC), Verdict::Go);
}

#[test]
fn owed_credit_stops_everything_but_one_try_the_person_asked_for() {
    let mut b = synced(3, 50, NOON);
    b.note(Fault::NoCredit, NOON, 0);
    let stop = Verdict::Stop(FreeStop::NoCredit);
    assert_eq!(b.admit(1, Interactive, NOON), stop);
    b.allow_credit_try();
    assert_eq!(
        b.admit(2, Background, NOON),
        stop,
        "the try is the person's"
    );
    assert_eq!(b.admit(3, Interactive, NOON), Verdict::Go);
    assert_eq!(b.admit(4, Interactive, NOON), stop, "one try");
    b.answered();
    assert_eq!(b.admit(4, Interactive, NOON), Verdict::Go);
    b.allow_credit_try();
    assert_eq!(b, {
        let mut same = b.clone();
        same.credit_try = false;
        same
    });
}

#[test]
fn a_pause_follows_what_openrouter_named() {
    let until = |fault, jitter| {
        let mut b = synced(0, 50, NOON);
        b.note(fault, NOON, jitter);
        b.paused_until(NOON).map(|at| at - NOON)
    };
    let platform = |reset, after| Fault::Platform {
        reset_at_ms: reset,
        retry_after_ms: after,
    };
    assert_eq!(
        until(platform(Some(NOON + 9 * SEC), Some(99 * SEC)), 600),
        Some(9_600)
    );
    assert_eq!(until(platform(None, Some(7 * SEC)), 600), Some(7_000));
    assert_eq!(until(platform(None, None), 600), Some(2_600));
    assert_eq!(
        until(
            Fault::CreditHeld {
                retry_after_ms: 4 * SEC
            },
            600
        ),
        Some(4_000)
    );
    assert_eq!(until(Fault::Upstream { rest_ms: 60 * SEC }, 600), None);
    // Each failure with no time waits longer, until one answers.
    let mut b = synced(0, 50, NOON);
    for (at, wait) in [
        (NOON, 2_000),
        (NOON + 10 * SEC, 4_000),
        (NOON + 20 * SEC, 8_000),
    ] {
        b.note(platform(None, None), at, 0);
        assert_eq!(b.paused_until(at), Some(at + wait));
    }
    b.answered();
    b.note(platform(None, None), NOON + 40 * SEC, 0);
    assert_eq!(b.paused_until(NOON + 40 * SEC), Some(NOON + 42 * SEC));
    let waits: Vec<u64> = (1..=8).map(backoff_ms).collect();
    assert_eq!(
        waits,
        [2_000, 4_000, 8_000, 16_000, 32_000, 60_000, 60_000, 60_000]
    );
    assert_eq!(backoff_ms(u32::MAX), 60_000);
}

#[test]
fn the_day_ends_at_midnight_utc_through_both_clock_changes() {
    // 2027-03-14 and 2027-11-07 change the clocks in New York, 2027-03-28 in
    // Berlin. The UTC day stays 24 hours long.
    for (noon, midnight) in [
        (1_805_025_600_000_u64, 1_805_068_800_000_u64),
        (1_806_235_200_000, 1_806_278_400_000),
        (1_825_588_800_000, 1_825_632_000_000),
    ] {
        assert_eq!(next_utc_midnight(noon), midnight);
        assert_eq!(next_utc_midnight(midnight - 1), midnight);
        assert_eq!(next_utc_midnight(midnight), midnight + 86_400_000);
    }
}

#[test]
fn a_limit_error_is_read_from_its_headers_and_its_body() {
    let headers = |rows: &[(&str, String)]| -> Vec<(String, String)> {
        rows.iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect()
    };
    let error = |message: &str, meta: Value| {
        json!({"error": {"code": 429, "message": message, "metadata": meta}}).to_string()
    };
    let reset = NOON + 9 * SEC;
    let platform = |reset_at_ms, retry_after_ms| {
        Some(Fault::Platform {
            reset_at_ms,
            retry_after_ms,
        })
    };

    // Header names in any case; the reset is Unix ms.
    let plain = error("Rate limit exceeded: free-models-per-min.", Value::Null);
    for name in [
        "X-RateLimit-Reset",
        "x-ratelimit-reset",
        "X-RATELIMIT-RESET",
    ] {
        let h = headers(&[(name, reset.to_string())]);
        assert_eq!(classify(429, &plain, &h, NOON), platform(Some(reset), None));
    }
    // OpenRouter also puts them inside the body, as text.
    let inside =
        json!({"headers": {"X-RateLimit-Reset": reset.to_string()}, "provider_name": null});
    assert_eq!(
        classify(429, &error("slow", inside), &[], NOON),
        platform(Some(reset), None)
    );
    let h = headers(&[("Retry-After", "7".into())]);
    assert_eq!(classify(429, &plain, &h, NOON), platform(None, Some(7_000)));
    assert_eq!(classify(429, "not json", &[], NOON), platform(None, None));

    // The day's cap, by its words or by a reset at the end of the UTC day.
    let day = error(
        "Rate limit exceeded: free-models-per-day. Add 10 credits",
        Value::Null,
    );
    assert_eq!(classify(429, &day, &[], NOON), Some(Fault::DailyCap));
    let h = headers(&[("x-ratelimit-reset", MIDNIGHT.to_string())]);
    assert_eq!(classify(429, &plain, &h, NOON), Some(Fault::DailyCap));

    // Only this model's provider, unless OpenRouter names its own reset.
    let theirs = error("Provider returned error", json!({"provider_code": 429}));
    assert_eq!(
        classify(429, &theirs, &[], NOON),
        Some(Fault::Upstream { rest_ms: 60_000 })
    );
    let h = headers(&[("retry-after", "12".into())]);
    assert_eq!(
        classify(429, &theirs, &h, NOON),
        Some(Fault::Upstream { rest_ms: 12_000 })
    );
    let h = headers(&[("x-ratelimit-reset", reset.to_string())]);
    assert_eq!(
        classify(429, &theirs, &h, NOON),
        platform(Some(reset), None)
    );

    // 402: owed credit, or a balance held by requests under way.
    assert_eq!(classify(402, "{}", &[], NOON), Some(Fault::NoCredit));
    let h = headers(&[("Retry-After", "3".into())]);
    assert_eq!(
        classify(402, "{}", &h, NOON),
        Some(Fault::CreditHeld {
            retry_after_ms: 3_000
        })
    );
    assert_eq!(classify(500, &day, &[], NOON), None);
}

#[test]
fn a_restart_keeps_the_count_the_pause_and_the_cap() {
    let d = dir("restart");
    change(&d, |b| {
        *b = synced(20, 50, NOON);
        assert_eq!(b.admit(7, Interactive, NOON), Verdict::Go);
        b.note(
            Fault::Platform {
                reset_at_ms: Some(NOON + 30 * SEC),
                retry_after_ms: None,
            },
            NOON,
            250,
        );
    });
    // Nothing is kept in memory, so this is what a new process reads.
    let s = load(&d).snapshot(NOON + SEC);
    assert_eq!(
        (s.used, s.minute_used, s.paused_until_ms),
        (21, 1, NOON + 30_250)
    );
    change(&d, |b| b.note(Fault::DailyCap, NOON, 0));
    assert!(load(&d).snapshot(MIDNIGHT - 1).daily_cap);
    assert!(!load(&d).snapshot(MIDNIGHT).daily_cap);
    // A file cut short is a fresh start, not a crash.
    fs::write(models_dir(&d).join(FREE_BUDGET_FILE), "{\"used\": 3").unwrap();
    assert_eq!(load(&d), FreeBudget::default());
    let _ = fs::remove_dir_all(&d);
}

/// The other process of [`processes_share_one_minute`]: run by it, with the
/// folder in the environment. On its own it has nothing to do.
#[test]
fn budget_child_process() {
    let Ok(d) = std::env::var("NYX_FREE_BUDGET_CHILD") else {
        return;
    };
    let mut went = 0;
    for i in 0..40 {
        let id = u64::from(std::process::id()) * 1_000 + i;
        // One waiter at a time from here: a refused one leaves the queue.
        let go = change(Path::new(&d), |b| {
            let v = b.admit(id, Interactive, NOON + i * 3 * SEC / 40);
            b.leave(id);
            v
        });
        went += u32::from(go == Verdict::Go);
    }
    fs::write(
        Path::new(&d).join(format!("went-{}", std::process::id())),
        went.to_string(),
    )
    .unwrap();
}

#[test]
fn processes_share_one_minute() {
    let d = dir("processes");
    change(&d, |b| *b = synced(0, 1_000, NOON));
    let me = std::env::current_exe().unwrap();
    let children: Vec<_> = (0..4)
        .map(|_| {
            std::process::Command::new(&me)
                .args([
                    "--exact",
                    "model_registry::free_budget::tests::budget_child_process",
                ])
                .env("NYX_FREE_BUDGET_CHILD", &d)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        })
        .collect();
    for mut c in children {
        assert!(c.wait().unwrap().success());
    }
    let went: u32 = fs::read_dir(&d)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("went-"))
        .map(|e| {
            fs::read_to_string(e.path())
                .unwrap()
                .parse::<u32>()
                .unwrap()
        })
        .sum();
    // 160 asked inside three seconds: sixteen at once, then the paced ones
    // wait. Every one that went is in the file, so no write was lost.
    let s = load(&d).snapshot(NOON + 3 * SEC);
    assert_eq!((went, s.used, s.minute_used), (16, 16, 16));
    let _ = fs::remove_dir_all(&d);
}

#[test]
fn the_file_holds_counts_and_times_only() {
    let mut b = synced(3, 50, NOON);
    let _ = b.admit(1, Interactive, NOON);
    let v = serde_json::to_value(&b).unwrap();
    let mut names: Vec<&String> = v.as_object().unwrap().keys().collect();
    names.sort();
    assert_eq!(
        names,
        [
            "calls",
            "capped_until_ms",
            "credit_try",
            "day",
            "limit",
            "no_credit",
            "paused_until_ms",
            "strikes",
            "sync_tried_ms",
            "synced_at_ms",
            "syncing_since_ms",
            "used",
            "waiting",
        ]
    );
}

#[test]
fn a_request_let_go_but_never_sent_costs_nothing() {
    let mut b = synced(49, 50, NOON);
    assert_eq!(b.admit(7, Interactive, NOON), Verdict::Go);
    assert!(b.cap_is_a_guess(NOON), "OpenRouter only said 49");
    b.take_back(7);
    b.take_back(7);
    let today = b.snapshot(NOON);
    assert_eq!((today.used, today.minute_used), (49, 0));
    assert!(!today.daily_cap && !b.cap_is_a_guess(NOON));
    let said = synced(50, 50, NOON);
    assert!(said.snapshot(NOON).daily_cap && !said.cap_is_a_guess(NOON));
}
