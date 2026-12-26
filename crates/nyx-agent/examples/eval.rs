//! Phase 16 parity harness. Dry-run is the default. `--live` is opt-in under
//! a hard dollar/token budget cap and never runs on default PR CI.

fn main() {
    nyx_core::test_support::data_dir::use_real_data_dir();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match nyx_agent::parse_args(&args) {
        Ok(opts) => opts,
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(1);
        }
    };
    if let Err(err) = nyx_agent::reject_live(&opts) {
        eprintln!("{err}");
        std::process::exit(1);
    }
    let (items, spend) = if opts.live {
        let suite = nyx_agent::run_live_suite(&opts);
        (suite.items, Some(suite.spend))
    } else {
        (nyx_agent::run_suite(&opts), None)
    };
    for item in &items {
        eprintln!(
            "eval item={} engine={} wall_ms={} success={} turns={} status={}",
            item.item, item.engine, item.wall_ms, item.success, item.turns, item.status
        );
    }
    if let Some(spend) = spend {
        eprintln!(
            "eval live spent_ticks={} budget_ticks={}",
            spend.spent_ticks, spend.budget_ticks
        );
    }
    let report = nyx_agent::render_report_with(&items, spend);
    if let Some(path) = &opts.out {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(err) = std::fs::create_dir_all(parent) {
                    eprintln!("could not create report directory: {err}");
                    std::process::exit(1);
                }
            }
        }
        if let Err(err) = std::fs::write(path, report.as_bytes()) {
            eprintln!("could not write report: {err}");
            std::process::exit(1);
        }
    }
    print!("{report}");
}
