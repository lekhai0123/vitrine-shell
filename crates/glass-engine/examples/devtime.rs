//! How long making a D3D11 device takes, by variant. devtime <variant>; run each in a fresh process.
use std::time::Instant;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

fn make(adapter: Option<&IDXGIAdapter>, flags: D3D11_CREATE_DEVICE_FLAG) -> f64 {
    let t = Instant::now();
    let (mut d, mut c) = (None, None);
    let kind = if adapter.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
    // SAFETY: valid out pointers.
    unsafe {
        D3D11CreateDevice(
            adapter,
            kind,
            HMODULE::default(),
            flags,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut d),
            None,
            Some(&mut c),
        )
        .expect("device");
    }
    t.elapsed().as_secs_f64() * 1000.0
}

fn main() {
    let v = std::env::args().nth(1).unwrap_or_default();
    let t0 = Instant::now();
    match v.as_str() {
        "plain" => println!("plain: {:.1} ms", make(None, D3D11_CREATE_DEVICE_FLAG(0))),
        "bgra" => println!("bgra: {:.1} ms", make(None, D3D11_CREATE_DEVICE_BGRA_SUPPORT)),
        "single" => println!(
            "bgra+singlethreaded: {:.1} ms",
            make(None, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_SINGLETHREADED)
        ),
        "adapter" => {
            // SAFETY: plain factory calls.
            let a: IDXGIAdapter = unsafe {
                let f: IDXGIFactory1 = CreateDXGIFactory1().expect("factory");
                f.EnumAdapters1(0).expect("adapter").cast().expect("cast")
            };
            let fac = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "factory+adapter {fac:.1} ms, then device {:.1} ms",
                make(Some(&a), D3D11_CREATE_DEVICE_BGRA_SUPPORT)
            );
        }
        "twice" => {
            let a = make(None, D3D11_CREATE_DEVICE_BGRA_SUPPORT);
            let b = make(None, D3D11_CREATE_DEVICE_BGRA_SUPPORT);
            println!("first {a:.1} ms, second in the same process {b:.1} ms");
        }
        "nothread" => println!(
            "bgra+prevent threading optimizations: {:.1} ms",
            make(None, D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS)
        ),
        "nothread2" => {
            let f = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
            let a = make(None, f);
            let b = make(None, f);
            println!("no threading: first {a:.1} ms, second {b:.1} ms");
        }
        _ => println!("variants: plain bgra single adapter twice"),
    }
}
