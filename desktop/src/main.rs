#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod window;

fn main() {
    #[cfg(windows)]
    if let Err(error) = window::run() {
        window::show_error(&format!("{error:#}"));
        std::process::exit(1);
    }
    #[cfg(not(windows))]
    eprintln!("HowHow Desktop requires Windows.");
}
