//! Puts Bootblock's icon (see src/icon_art.rs) into the .exe, for Explorer, the taskbar
//! and the window's title bar.
//!
//! Windows keeps a program's icon as resources in the .exe. Rather than needing a
//! resource compiler, this writes the compiled resource file (.res) itself: one icon
//! group (resource 1) holding the icon at each size Windows asks for. Microsoft's linker
//! takes a .res file as it is. (Building with the GNU toolchain, the .exe has no icon.)

include!("src/icon_art.rs");

/// The sizes in the icon group: what Windows uses at 100% to 300% scaling, and Explorer's
/// large views.
const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 128, 256];

fn main() {
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-changed=build.rs");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    if !(windows && msvc) {
        return;
    }
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("bootblock-icon.res");
    std::fs::write(&out, icon_res()).expect("writing the icon resource");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// One resource in a .res file: its header (numeric type and name), then its data, each
/// padded to four bytes.
fn resource(out: &mut Vec<u8>, kind: u16, name: u16, flags: u16, data: &[u8]) {
    let header_size = 32u32;
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(header_size.to_le_bytes());
    out.extend([0xFF, 0xFF]);
    out.extend(kind.to_le_bytes());
    out.extend([0xFF, 0xFF]);
    out.extend(name.to_le_bytes());
    out.extend(0u32.to_le_bytes()); // data version
    out.extend(flags.to_le_bytes());
    // Language: English (US); none for the empty resource that starts the file.
    out.extend(if kind == 0 { 0u16 } else { 0x0409 }.to_le_bytes());
    out.extend(0u32.to_le_bytes()); // version
    out.extend(0u32.to_le_bytes()); // characteristics
    out.extend(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

/// One size of the icon as Windows stores it: a bitmap header (twice the height, for
/// the colour image and its mask), the 32-bit colour rows bottom up, then the 1-bit
/// mask rows (all shown: the alpha channel says what's see-through).
fn icon_image(size: u32) -> Vec<u8> {
    let px = b_icon(size);
    let mut d = Vec::new();
    d.extend(40u32.to_le_bytes());
    d.extend((size as i32).to_le_bytes());
    d.extend((size as i32 * 2).to_le_bytes());
    d.extend(1u16.to_le_bytes());
    d.extend(32u16.to_le_bytes());
    d.extend(0u32.to_le_bytes()); // uncompressed
    let mask_row = size.div_ceil(32) * 4;
    d.extend((size * size * 4 + mask_row * size).to_le_bytes());
    d.extend([0u8; 16]);
    for y in (0..size).rev() {
        for x in 0..size {
            d.extend(px[(y * size + x) as usize].to_le_bytes()); // B, G, R, A
        }
    }
    d.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
    d
}

/// The whole .res: the empty resource every .res starts with, each size as an icon
/// (resources 1 up), and the group that lists them (resource 1).
fn icon_res() -> Vec<u8> {
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    let mut out = Vec::new();
    resource(&mut out, 0, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend(0u16.to_le_bytes());
    group.extend(1u16.to_le_bytes()); // icons
    group.extend((SIZES.len() as u16).to_le_bytes());
    for (i, &size) in SIZES.iter().enumerate() {
        let image = icon_image(size);
        let id = i as u16 + 1;
        resource(&mut out, RT_ICON, id, 0x1010, &image);
        let side = if size >= 256 { 0 } else { size as u8 };
        group.extend([side, side, 0, 0]);
        group.extend(1u16.to_le_bytes()); // planes
        group.extend(32u16.to_le_bytes()); // bits per pixel
        group.extend((image.len() as u32).to_le_bytes());
        group.extend(id.to_le_bytes());
    }
    resource(&mut out, RT_GROUP_ICON, 1, 0x1030, &group);
    out
}
