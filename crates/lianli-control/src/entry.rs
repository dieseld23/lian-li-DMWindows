#[cfg(unix)]
include!("main.rs");

#[cfg(not(unix))]
fn main() {
    eprintln!("This helper manages Linux services and is not used on this platform");
    std::process::exit(1);
}
