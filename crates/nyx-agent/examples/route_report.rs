//! Print how routing went over the last 7 days: switch, bounce, online
//! fallback, under-powered and mismatch rates, and the time spent loading
//! models. Reads this computer's routing telemetry. Nothing is sent.
//!
//! ```text
//! cargo run -p nyx-agent --example route_report [-- <config dir>]
//! ```

use std::path::PathBuf;

use nyx_core::route_telemetry::REPORT_DAYS;

fn main() {
    nyx_core::test_support::data_dir::use_real_data_dir();
    let dir = std::env::args_os()
        .nth(1)
        .map_or_else(nyx_agent::perm::app_config_dir, PathBuf::from);
    match nyx_agent::route::telemetry::report(&dir, nyx_core::now_ms()) {
        Ok(Some(report)) => {
            println!("Routing over the last {REPORT_DAYS} days");
            print!("{report}");
        }
        Ok(None) => println!("No routing telemetry in {} yet.", dir.display()),
        Err(why) => {
            eprintln!("{why}");
            std::process::exit(1);
        }
    }
}
