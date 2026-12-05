//! First GPUI window for the CANFlow Rust rewrite.
//!
//! The chart is drawn here. Geometry lives in `canflow-core` so it can be
//! tested without a display. Linux CI only needs `cargo check` for this crate.

mod paint;
mod view;

fn main() {
    view::run();
}
