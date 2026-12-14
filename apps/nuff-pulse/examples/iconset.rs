//! Writes the PNGs of the macOS app icon (`nuff-pulse.iconset`) from the
//! same drawing as the tray and window icons; `iconutil` turns the folder
//! into `nuff-pulse.icns` (see `macos/bundle.sh`).
//!
//!   cargo run --example iconset -- <folder>

use std::path::PathBuf;

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).expect("usage: iconset <folder>"));
    std::fs::create_dir_all(&dir).expect("create the iconset folder");
    for base in [16u32, 32, 128, 256, 512] {
        for scale in [1u32, 2] {
            let size = base * scale;
            let name = if scale == 1 {
                format!("icon_{base}x{base}.png")
            } else {
                format!("icon_{base}x{base}@2x.png")
            };
            let file = std::fs::File::create(dir.join(name)).expect("create a PNG");
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), size, size);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().expect("PNG header");
            w.write_image_data(&nuff_pulse::icon::render(size, 0, true))
                .expect("PNG data");
        }
    }
}
