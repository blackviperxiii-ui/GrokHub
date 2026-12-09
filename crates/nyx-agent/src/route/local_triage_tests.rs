use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Instant;

#[test]
fn a_reply_must_open_with_exactly_one_label() {
    let cases: &[(&str, Option<TaskClass>)] = &[
        ("coding", Some(TaskClass::Coding)),
        ("Coding.", Some(TaskClass::Coding)),
        ("  \"reasoning\"\n", Some(TaskClass::HardReasoning)),
        ("QUICK", Some(TaskClass::QuickQa)),
        ("casual", Some(TaskClass::Casual)),
        ("summarize", Some(TaskClass::Summarize)),
        ("general", Some(TaskClass::General)),
        ("I think it is coding", None),
        ("codingish", None),
        ("agentic", None),
        ("", None),
        ("   ", None),
    ];
    for (reply, want) in cases {
        assert_eq!(parse(reply), *want, "reply {reply:?}");
    }
}

#[test]
fn the_prompt_reads_at_most_600_characters_of_the_message() {
    let long = "x".repeat(5_000);
    let p = prompt(&long);
    assert!(p.ends_with(&format!("Message:\n{}", "x".repeat(600))));
    assert!(prompt("  hi  ").ends_with("Message:\nhi"));
}

#[test]
fn a_timely_label_places_the_turn() {
    let got = run(Duration::from_secs(5), || Ok("coding".into()));
    assert_eq!(got, Some(TaskClass::Coding));
}

#[test]
fn a_failed_or_unusable_answer_is_no_answer() {
    assert_eq!(run(Duration::from_secs(5), || Err("down".into())), None);
    assert_eq!(run(Duration::from_secs(5), || Ok("maybe".into())), None);
    assert_eq!(run(Duration::from_secs(5), || Ok(String::new())), None);
}

#[test]
fn a_late_answer_is_dropped_at_the_cap() {
    let started = Instant::now();
    let got = run(Duration::from_millis(50), || {
        std::thread::sleep(Duration::from_secs(3));
        Ok("coding".into())
    });
    assert_eq!(got, None);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "waited {:?} for a 50 ms cap",
        started.elapsed()
    );
}

fn serve_once(reply: Option<&'static str>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let Ok((mut conn, _)) = listener.accept() else {
            return;
        };
        let mut buf = [0u8; 8192];
        let _ = conn.read(&mut buf);
        match reply {
            Some(body) => {
                let _ = write!(
                    conn,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
            None => std::thread::sleep(Duration::from_secs(3)),
        }
    });
    url
}

#[test]
fn the_server_call_reads_the_label_from_a_chat_completion() {
    let url = serve_once(Some(r#"{"choices":[{"message":{"content":"reasoning"}}]}"#));
    let reply = ask_server(&url, "token", "p", Duration::from_secs(5)).unwrap();
    assert_eq!(reply, "reasoning");
    assert_eq!(parse(&reply), Some(TaskClass::HardReasoning));
}

#[test]
fn a_silent_server_gives_up_at_the_cap() {
    let url = serve_once(None);
    let started = Instant::now();
    let got = ask_server(&url, "token", "p", Duration::from_millis(200));
    assert!(got.is_err(), "{got:?}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "waited {:?} for a 200 ms cap",
        started.elapsed()
    );
}
