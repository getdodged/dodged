//! Source of `dodged.exe` here: the test EXE of the launcher record
//! fixture of step U1 in testnet (record №4). It is not a launcher: it exits
//! with code 7 and does nothing else. Not part of the crate. Built with
//! rustc 1.92.0 (MSVC), 2 560 bytes:
//!
//! ```text
//! rustc --edition 2021 -C opt-level=z -C panic=abort -C debuginfo=0 -C strip=symbols \
//!   -C link-arg=/ENTRY:mainCRTStartup -C link-arg=/SUBSYSTEM:CONSOLE \
//!   -C link-arg=/NODEFAULTLIB -C link-arg=/BREPRO -C link-arg=/DEBUG:NONE \
//!   -o dodged.exe dodged-fixture.rs
//! ```
#![no_std]
#![no_main]

#[link(name = "kernel32")]
extern "system" {
    fn ExitProcess(code: u32) -> !;
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    unsafe { ExitProcess(101) }
}

#[no_mangle]
pub extern "system" fn mainCRTStartup() -> ! {
    unsafe { ExitProcess(7) }
}
