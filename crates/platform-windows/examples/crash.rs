//! Checks that a panic and an access violation both reach the log: `crash panic` or `crash fault`.
fn main() {
    let d = std::env::temp_dir().join("vitrine-crash");
    platform_windows::log::start("crash", d);
    if std::env::args().nth(1).as_deref() == Some("panic") {
        panic!("test panic");
    }
    // SAFETY: deliberately not; this must fault.
    unsafe { std::ptr::write_volatile(8 as *mut u32, 1) };
}
