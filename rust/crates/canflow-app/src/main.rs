//! GPUI Kit analysis window for the CANFlow Rust rewrite.
//!
//! Title bar, toolbar and status bar come from GPUI Kit. Tracks use Kit LineChart.
//! Geometry and decode live in `canflow-core`.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod capture;
mod chrome;
mod editors;
mod launch;
mod tracks;
mod view;
mod workspace;

fn main() {
    let launch = match launch::parse(std::env::args().skip(1)) {
        Ok(launch) => launch,
        Err(message) => {
            report(&message);
            if message.starts_with("canflow ") {
                std::process::exit(0);
            }
            std::process::exit(2);
        }
    };
    workspace::run(launch);
}

fn report(message: &str) {
    eprintln!("{message}");
    #[cfg(windows)]
    write_attached_console(message);
}

/// Release builds use the Windows GUI subsystem so double-click does not open
/// a console. Attach to a parent console so `--help` is still visible from
/// cmd.exe or PowerShell. A missing parent console is the double-click path.
#[cfg(windows)]
fn write_attached_console(message: &str) {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;

    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
        fn GetStdHandle(standard_handle: u32) -> *mut c_void;
        fn WriteConsoleW(
            console: *mut c_void,
            buffer: *const u16,
            length: u32,
            written: *mut u32,
            reserved: *mut c_void,
        ) -> i32;
    }

    unsafe {
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return;
        }
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle.is_null() || handle == -1isize as *mut c_void {
            return;
        }
        let mut wide: Vec<u16> = message.encode_utf16().collect();
        if !message.ends_with('\n') {
            wide.push(u16::from(b'\r'));
            wide.push(u16::from(b'\n'));
        }
        let mut written = 0u32;
        let _ = WriteConsoleW(
            handle,
            wide.as_ptr(),
            u32::try_from(wide.len()).unwrap_or(u32::MAX),
            &mut written,
            std::ptr::null_mut(),
        );
    }
}
