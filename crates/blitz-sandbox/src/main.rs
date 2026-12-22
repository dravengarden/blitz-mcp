//! The helper process of `blitz-sandbox`. Not meant to be started by hand.

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn main() -> std::process::ExitCode {
    blitz_sandbox::dispatch().unwrap_or_else(|| {
        eprintln!("blitz-sandbox is started by the blitz-sandbox library");
        std::process::ExitCode::FAILURE
    })
}

#[cfg(not(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
)))]
fn main() {}
