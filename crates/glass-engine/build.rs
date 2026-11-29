//! Compiles HLSL to bytecode at build time so the runtime never loads d3dcompiler.
use std::{env, fs, path::Path};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{D3D_SHADER_MACRO, ID3DBlob};
use windows::core::{PCSTR, s};

fn bytes(b: &ID3DBlob) -> Vec<u8> {
    // SAFETY: blob owns its buffer.
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec() }
}

fn main() {
    let file = "../../shaders/glass.hlsl";
    println!("cargo:rerun-if-changed={file}");
    let src = fs::read(file).expect("shader source");
    let out = env::var("OUT_DIR").expect("OUT_DIR");
    for (name, entry, target, chroma) in [
        ("vs", "vs", "vs_4_0", false),
        ("down", "ps_down", "ps_4_0", false),
        ("up", "ps_up", "ps_4_0", false),
        ("glass", "ps_glass", "ps_4_0", false),
        ("glass_chroma", "ps_glass", "ps_4_0", true),
        ("avg", "ps_avg", "ps_4_0", false),
        ("diff", "ps_diff", "ps_4_0", false),
        ("flat", "ps_flat", "ps_4_0", false),
    ] {
        let (e, t) = (format!("{entry}\0"), format!("{target}\0"));
        let defs = [
            D3D_SHADER_MACRO { Name: s!("CHROMA"), Definition: if chroma { s!("1") } else { s!("0") } },
            D3D_SHADER_MACRO::default(),
        ];
        let (mut code, mut err) = (None, None);
        // SAFETY: NUL-terminated strings and live buffers.
        let r = unsafe {
            D3DCompile(
                src.as_ptr().cast(),
                src.len(),
                s!("glass.hlsl"),
                Some(defs.as_ptr()),
                None,
                PCSTR(e.as_ptr()),
                PCSTR(t.as_ptr()),
                D3DCOMPILE_OPTIMIZATION_LEVEL3,
                0,
                &mut code,
                Some(&mut err),
            )
        };
        if r.is_err() {
            let m = err.map(|b| String::from_utf8_lossy(&bytes(&b)).into_owned()).unwrap_or_default();
            panic!("{entry}: {m}");
        }
        fs::write(Path::new(&out).join(format!("{name}.cso")), bytes(&code.expect("bytecode"))).expect("write");
    }
}
