//! Embeds the nuff-pulse icon in the exe, so Explorer, the taskbar, Task
//! Manager and the Start with Windows entry show it. The images come from
//! `src/icon.rs`, the same code that draws the tray and window icons. The
//! build writes them as a compiled resource file (`.res`) and passes it to the
//! MSVC linker, so no resource compiler is needed. Other targets get no
//! embedded icon.

#[path = "src/icon.rs"]
#[allow(dead_code)]
mod icon;

use std::path::PathBuf;

/// The sizes Windows picks from: small icons at 100–250 % scaling, the
/// taskbar, Explorer's views (which scale 256 down for the sizes between).
/// 256 is stored as PNG, the others as bitmaps.
const SIZES: [u32; 8] = [16, 20, 24, 32, 40, 48, 64, 256];

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if os != "windows" || env != "msvc" {
        return;
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR is set"));
    let res = out.join("nuff-pulse-icon.res");
    std::fs::write(&res, icon_res()).expect("write the icon resource");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}

/// A `.res` file with one icon group (id 1) and an icon per size (ids 1..).
fn icon_res() -> Vec<u8> {
    let mut res = Vec::new();
    // A .res file starts with an empty entry.
    resource(&mut res, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend(0u16.to_le_bytes()); // reserved
    group.extend(1u16.to_le_bytes()); // type: icon
    group.extend((SIZES.len() as u16).to_le_bytes());
    for (i, &size) in SIZES.iter().enumerate() {
        let id = i as u16 + 1;
        let rgba = icon::render(size, 0, true);
        let image = if size >= 256 {
            png(size, &rgba)
        } else {
            dib(size, &rgba)
        };
        resource(&mut res, RT_ICON, id, &image);
        let side = if size >= 256 { 0 } else { size as u8 };
        group.extend([side, side, 0, 0]); // width, height, colours, reserved
        group.extend(1u16.to_le_bytes()); // planes
        group.extend(32u16.to_le_bytes()); // bits per pixel
        group.extend((image.len() as u32).to_le_bytes());
        group.extend(id.to_le_bytes());
    }
    resource(&mut res, RT_GROUP_ICON, 1, &group);
    res
}

/// Appends one resource with a numeric type and name, language neutral.
fn resource(res: &mut Vec<u8>, kind: u16, name: u16, data: &[u8]) {
    const HEADER_SIZE: u32 = 32;
    // MOVEABLE | DISCARDABLE, plus PURE for groups, as rc.exe writes them.
    let flags: u16 = match kind {
        0 => 0,
        RT_GROUP_ICON => 0x1030,
        _ => 0x1010,
    };
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(HEADER_SIZE.to_le_bytes());
    res.extend([0xFF, 0xFF]);
    res.extend(kind.to_le_bytes());
    res.extend([0xFF, 0xFF]);
    res.extend(name.to_le_bytes());
    res.extend(0u32.to_le_bytes()); // data version
    res.extend(flags.to_le_bytes());
    res.extend(0u16.to_le_bytes()); // language: neutral
    res.extend(0u32.to_le_bytes()); // version
    res.extend(0u32.to_le_bytes()); // characteristics
    res.extend(data);
    while !res.len().is_multiple_of(4) {
        res.push(0);
    }
}

/// An icon image as a 32-bit bitmap: header, bottom-up BGRA rows, then the
/// 1-bit mask (set where the pixel is fully transparent).
fn dib(size: u32, rgba: &[u8]) -> Vec<u8> {
    let s = size as usize;
    let mask_row = s.div_ceil(32) * 4;
    let mut out = Vec::with_capacity(40 + s * s * 4 + mask_row * s);
    out.extend(40u32.to_le_bytes()); // header size
    out.extend((size as i32).to_le_bytes());
    out.extend((2 * size as i32).to_le_bytes()); // colour rows plus mask rows
    out.extend(1u16.to_le_bytes()); // planes
    out.extend(32u16.to_le_bytes()); // bits per pixel
    out.extend(0u32.to_le_bytes()); // BI_RGB
    out.extend(((s * s * 4 + mask_row * s) as u32).to_le_bytes());
    out.extend([0u8; 16]); // resolution, palette
    for y in (0..s).rev() {
        for x in 0..s {
            let p = &rgba[(y * s + x) * 4..][..4];
            out.extend([p[2], p[1], p[0], p[3]]);
        }
    }
    for y in (0..s).rev() {
        let mut row = vec![0u8; mask_row];
        for x in 0..s {
            if rgba[(y * s + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        out.extend(row);
    }
    out
}

fn png(size: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, size, size);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    let mut w = enc.write_header().expect("PNG header");
    w.write_image_data(rgba).expect("PNG data");
    w.finish().expect("PNG end");
    out
}
