//! Embeds `icon.svg` as Windows resource ID 1 (the icon GPUI and Explorer load).

fn main() {
    println!("cargo:rerun-if-changed=../../icon.svg");

    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows::embed_app_icon();
    }
}

#[cfg(windows)]
mod windows {
    use std::env;
    use std::fs;
    use std::path::{Path, PathBuf};

    use resvg::{tiny_skia, usvg};

    const ICON_SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];

    fn render_svg_frame(tree: &usvg::Tree, size: u32) -> Vec<u8> {
        let mut pixmap = tiny_skia::Pixmap::new(size, size).expect("valid icon dimensions");
        let svg_size = tree.size();
        let sx = size as f32 / svg_size.width();
        let sy = size as f32 / svg_size.height();
        let scale = sx.min(sy);
        let dx = (size as f32 - svg_size.width() * scale) * 0.5;
        let dy = (size as f32 - svg_size.height() * scale) * 0.5;
        let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(dx, dy);
        resvg::render(tree, transform, &mut pixmap.as_mut());

        // Encode as a 32-bit BGRA bottom-up DIB + zero AND mask for broad Windows/rc.exe support.
        let w = size;
        let h = size;
        let mask_row_bytes = (w.div_ceil(32) * 4) as usize;
        let mask_size = mask_row_bytes * h as usize;
        let pixel_bytes = (w * h * 4) as usize;
        let mut dib = Vec::with_capacity(40 + pixel_bytes + mask_size);

        // BITMAPINFOHEADER (40 bytes)
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
        dib.extend_from_slice(&((h * 2) as i32).to_le_bytes()); // biHeight (color + AND mask)
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
        dib.extend_from_slice(&(pixel_bytes as u32).to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

        let pixels = pixmap.pixels();
        for y in (0..h as usize).rev() {
            let row = &pixels[y * w as usize..(y + 1) * w as usize];
            for p in row {
                let c = p.demultiply();
                dib.extend_from_slice(&[c.blue(), c.green(), c.red(), c.alpha()]);
            }
        }
        dib.resize(dib.len() + mask_size, 0u8);
        dib
    }

    fn build_ico(svg_path: &Path) -> Vec<u8> {
        let svg_bytes = fs::read(svg_path).expect("failed to read icon.svg");
        let tree = usvg::Tree::from_data(&svg_bytes, &usvg::Options::default())
            .expect("failed to parse icon.svg");

        let frames: Vec<(u32, Vec<u8>)> = ICON_SIZES
            .iter()
            .map(|&s| (s, render_svg_frame(&tree, s)))
            .collect();

        let count = frames.len() as u16;
        let mut ico = Vec::new();
        // ICONDIR
        ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // type = 1 (icon)
        ico.extend_from_slice(&count.to_le_bytes());

        let mut offset = 6u32 + (frames.len() as u32) * 16;
        for (size, data) in &frames {
            let dim = if *size >= 256 { 0u8 } else { *size as u8 };
            ico.push(dim); // bWidth
            ico.push(dim); // bHeight
            ico.push(0); // bColorCount
            ico.push(0); // bReserved
            ico.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
            ico.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
            ico.extend_from_slice(&(data.len() as u32).to_le_bytes());
            ico.extend_from_slice(&offset.to_le_bytes());
            offset += data.len() as u32;
        }
        for (_, data) in frames {
            ico.extend_from_slice(&data);
        }
        ico
    }

    pub(super) fn embed_app_icon() {
        let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
        let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
        let ico_path = out_dir.join("app.ico");
        let rc_path = out_dir.join("app.rc");

        let ico_bytes = build_ico(&manifest_dir.join("../../icon.svg"));
        fs::write(&ico_path, ico_bytes).expect("failed to write app.ico");

        // Use forward slashes in the .rc string so rc.exe doesn't interpret backslashes as escapes.
        // Only embed ICON ID 1 here; gpui already embeds RT_MANIFEST ID 1.
        let ico_rc = ico_path.to_string_lossy().replace('\\', "/");
        fs::write(&rc_path, format!("1 ICON \"{ico_rc}\"\n")).expect("failed to write app.rc");

        embed_resource::compile(&rc_path, embed_resource::NONE)
            .manifest_required()
            .expect("failed to compile Windows icon resource");
    }
}
