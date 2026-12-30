//! Write an offline regression case from a failed session's spans.
//!
//! ```text
//! cargo run -p nyx-agent --example capture_regression -- \
//!   --session <id> [--miss action_loop] [--expect present] [--out <dir>]
//!
//! cargo run -p nyx-agent --example capture_regression -- \
//!   --from-fixture action_loop [--expect present] [--out <dir>]
//! ```
//!
//! Spans are already redacted at write. The scrub check refuses a case that
//! still holds a key-shaped string, an email, or a real home-folder path.
//! Generated cases run with `cargo test -p nyx-agent regression_fixture`.

use std::path::PathBuf;
use std::process::ExitCode;

use nyx_agent::{
    capture_from_builtin, capture_from_session, write_case, EXPECT_PRESENT, FIXTURE_ACTION_LOOP,
    REGRESSIONS_DIR,
};

fn main() -> ExitCode {
    nyx_core::test_support::data_dir::use_real_data_dir();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse(&args) {
        Ok(o) => o,
        Err(why) => {
            eprintln!("{why}");
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };

    let case = if let Some(fixture) = &opts.from_fixture {
        match capture_from_builtin(fixture, &opts.expect, &opts.ask) {
            Ok(c) => c,
            Err(why) => {
                eprintln!("{why}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        let session = opts.session.as_deref().unwrap_or("");
        let config = opts
            .config_dir
            .clone()
            .unwrap_or_else(nyx_agent::perm::config_dir);
        match capture_from_session(
            &config,
            session,
            opts.step.as_deref(),
            opts.miss.as_deref(),
            &opts.expect,
            &opts.ask,
        ) {
            Ok(c) => c,
            Err(why) => {
                eprintln!("{why}");
                return ExitCode::FAILURE;
            }
        }
    };

    let out = opts
        .out
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(REGRESSIONS_DIR));
    match write_case(&out, &case) {
        Ok(path) => {
            println!("{}", path.display());
            eprintln!(
                "wrote {} (miss={}, expect={})",
                case.id, case.miss.detector, case.expect
            );
            ExitCode::SUCCESS
        }
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

struct Opts {
    session: Option<String>,
    step: Option<String>,
    miss: Option<String>,
    expect: String,
    ask: String,
    out: Option<PathBuf>,
    config_dir: Option<PathBuf>,
    from_fixture: Option<String>,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut opts = Opts {
        session: None,
        step: None,
        miss: None,
        expect: EXPECT_PRESENT.into(),
        ask: String::new(),
        out: None,
        config_dir: None,
        from_fixture: None,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--session" => {
                opts.session = Some(need(args, i, "--session")?.into());
                i += 2;
            }
            "--step" => {
                opts.step = Some(need(args, i, "--step")?.into());
                i += 2;
            }
            "--miss" => {
                opts.miss = Some(need(args, i, "--miss")?.into());
                i += 2;
            }
            "--expect" => {
                opts.expect = need(args, i, "--expect")?.into();
                i += 2;
            }
            "--ask" => {
                opts.ask = need(args, i, "--ask")?.into();
                i += 2;
            }
            "--out" => {
                opts.out = Some(PathBuf::from(need(args, i, "--out")?));
                i += 2;
            }
            "--config-dir" => {
                opts.config_dir = Some(PathBuf::from(need(args, i, "--config-dir")?));
                i += 2;
            }
            "--from-fixture" => {
                opts.from_fixture = Some(need(args, i, "--from-fixture")?.into());
                i += 2;
            }
            "-h" | "--help" => return Err(usage()),
            other => return Err(format!("unknown argument `{other}`")),
        }
    }
    if opts.from_fixture.is_none() && opts.session.as_ref().is_none_or(|s| s.is_empty()) {
        return Err(format!(
            "pass --session <id> or --from-fixture {FIXTURE_ACTION_LOOP}"
        ));
    }
    Ok(opts)
}

fn need<'a>(args: &'a [String], i: usize, flag: &str) -> Result<&'a str, String> {
    args.get(i + 1)
        .map(|s| s.as_str())
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn usage() -> String {
    format!(
        "usage: capture_regression --session <id> [--miss <detector>] [--expect present|absent]\n\
         \t[--step <n|session:ts>] [--ask <text>] [--out <dir>] [--config-dir <path>]\n\
         \tcapture_regression --from-fixture {FIXTURE_ACTION_LOOP} [--expect present|absent] [--out <dir>]"
    )
}
