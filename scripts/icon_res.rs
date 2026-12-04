// Shared by the build scripts (`include!`): embeds an icon from assets/icons into the executable.
//
// The .ico is turned into a compiled resource file (.res) here, in the documented RES layout, and handed to the MSVC
// linker, so no resource compiler has to be installed. The icon becomes resource 1, which Windows shows for the
// program (Explorer, Start menu, Alt+Tab) and which windows load with LoadIconW(instance, 1).

/// Writes `<OUT_DIR>/icon.res` from `assets/icons/<name>.ico` and links it into every binary of the package.
#[allow(dead_code)]
fn embed_icon(name: &str) {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR");
    let ico = std::path::Path::new(&manifest).join("../../assets/icons").join(format!("{name}.ico"));
    println!("cargo:rerun-if-changed={}", ico.display());
    let data = std::fs::read(&ico).unwrap_or_else(|e| panic!("{}: {e}", ico.display()));
    let res = icon_res(&data).unwrap_or_else(|| panic!("{}: not an icon file", ico.display()));
    let out = std::path::Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("icon.res");
    std::fs::write(&out, res).expect("icon.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// One resource entry: header with ordinal type and name, then the data padded to four bytes.
fn res_entry(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    let u32le = |v: u32| v.to_le_bytes();
    out.extend(u32le(data.len() as u32)); // DataSize
    out.extend(u32le(32)); // HeaderSize
    out.extend([0xFF, 0xFF]);
    out.extend(kind.to_le_bytes()); // TYPE
    out.extend([0xFF, 0xFF]);
    out.extend(id.to_le_bytes()); // NAME
    out.extend(u32le(0)); // DataVersion
    out.extend(0x1030u16.to_le_bytes()); // MemoryFlags: moveable, pure, discardable
    out.extend(0x0409u16.to_le_bytes()); // LanguageId: en-US
    out.extend(u32le(0)); // Version
    out.extend(u32le(0)); // Characteristics
    out.extend(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// RT_ICON per image (ids 1..), then RT_GROUP_ICON 1 listing them. None if `ico` is not a valid icon file.
fn icon_res(ico: &[u8]) -> Option<Vec<u8>> {
    let u16at = |at: usize| Some(u16::from_le_bytes(ico.get(at..at + 2)?.try_into().ok()?));
    let u32at = |at: usize| Some(u32::from_le_bytes(ico.get(at..at + 4)?.try_into().ok()?));
    if u16at(0)? != 0 || u16at(2)? != 1 {
        return None;
    }
    let n = u16at(4)? as usize;
    let mut out = Vec::new();
    // A resource file starts with an empty entry.
    out.extend([0u8, 0, 0, 0, 32, 0, 0, 0, 0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0, 0]);
    out.extend([0u8; 16]);
    let mut group = Vec::new();
    group.extend(0u16.to_le_bytes());
    group.extend(1u16.to_le_bytes());
    group.extend((n as u16).to_le_bytes());
    for i in 0..n {
        let e = 6 + i * 16;
        let head = ico.get(e..e + 8)?; // width, height, colours, reserved, planes, bit count
        let (size, offset) = (u32at(e + 8)? as usize, u32at(e + 12)? as usize);
        let image = ico.get(offset..offset + size)?;
        res_entry(&mut out, 3, (i + 1) as u16, image); // RT_ICON
        group.extend(head);
        group.extend((size as u32).to_le_bytes());
        group.extend(((i + 1) as u16).to_le_bytes());
    }
    res_entry(&mut out, 14, 1, &group); // RT_GROUP_ICON
    Some(out)
}
