//! GPUI Kit analysis window for the CANFlow Rust rewrite.
//!
//! Toolbar controls come from GPUI Kit. The chart is still drawn here.
//! Geometry and decode live in `canflow-core`.

mod capture;
mod editors;
mod launch;
mod paint;
mod view;

fn main() {
    let launch = match launch::parse(std::env::args().skip(1)) {
        Ok(launch) => launch,
        Err(message) => {
            eprintln!("{message}");
            if message.starts_with("canflow ") {
                std::process::exit(0);
            }
            std::process::exit(2);
        }
    };
    view::run(launch);
}
