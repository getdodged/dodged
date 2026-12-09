//! The network role as a program of its own, for the Windows acceptance of
//! the role boundary (`dodged-core/tests/net_sandbox.rs`).
//!
//! The launcher starts the same role as `dodged.exe --role=net`; this
//! binary is not part of a release.

fn main() {
    if let Err(error) = dodged_net::run_net_role() {
        eprintln!("dodged net role failed: {error:#}");
        std::process::exit(1);
    }
}
