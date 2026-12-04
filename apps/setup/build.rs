//! The installer carries the programs it installs. `scripts/package.ps1` builds them first and names the
//! bundle in VITRINE_PAYLOAD; an ordinary workspace build gets an empty bundle and an installer that says so.
use std::path::Path;

include!("../../scripts/icon_res.rs");

fn main() {
    embed_icon("vitrine");
    // Common Controls 6: the dialogs in the current Windows look (task dialogs need it).
    println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bins=/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' \
         version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'"
    );
    println!("cargo:rerun-if-env-changed=VITRINE_PAYLOAD");
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let to = Path::new(&out).join("payload.bin");
    match std::env::var("VITRINE_PAYLOAD") {
        Ok(p) if !p.is_empty() => {
            println!("cargo:rerun-if-changed={p}");
            std::fs::copy(&p, &to).expect("payload");
        }
        _ => std::fs::write(&to, b"").expect("empty payload"),
    }
}
