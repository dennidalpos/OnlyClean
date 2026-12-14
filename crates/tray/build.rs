//! Compiles the Slint UI and gives `onlyclean-tray.exe` its icon.
//!
//! The icon is drawn by `src/icon_art.rs`. From it this script writes a
//! compiled `.res` (RT_ICON + RT_GROUP_ICON) that `link.exe` embeds, so
//! Explorer, the Start menu shortcut and the taskbar show it without rc.exe,
//! and `onlyclean-tray.ico` next to the binaries for the MSI (toast icon).

include!("src/icon_art.rs");

use std::path::{Path, PathBuf};

const SIZES: [u32; 9] = [16, 20, 24, 32, 40, 48, 64, 96, 128];

/// One icon image as a 32-bit DIB (header + bottom-up BGRA + AND mask).
fn dib(size: u32) -> Vec<u8> {
    let rgba = icon_rgba(size);
    let mut out = Vec::new();
    for v in [40u32, size, size * 2] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
    for _ in 0..6 {
        out.extend_from_slice(&0u32.to_le_bytes()); // compression, sizes, colors
    }
    for y in (0..size).rev() {
        for x in 0..size {
            let i = ((y * size + x) * 4) as usize;
            out.extend_from_slice(&[rgba[i + 2], rgba[i + 1], rgba[i], rgba[i + 3]]);
        }
    }
    let mask_row = size.div_ceil(32) * 4;
    out.extend(std::iter::repeat_n(0u8, (mask_row * size) as usize));
    out
}

fn pad4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

/// One RESOURCEHEADER + data, numeric type and name.
fn resource(buf: &mut Vec<u8>, ty: u16, name: u16, flags: u16, data: &[u8]) {
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes());
    buf.extend_from_slice(&32u32.to_le_bytes());
    for v in [0xFFFF, ty, 0xFFFF, name] {
        buf.extend_from_slice(&u16::to_le_bytes(v));
    }
    buf.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    buf.extend_from_slice(&flags.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes()); // language neutral
    buf.extend_from_slice(&0u32.to_le_bytes()); // Version
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(data);
    pad4(buf);
}

fn dir_entry_head(buf: &mut Vec<u8>, size: u32, bytes: usize) {
    let dim = if size >= 256 { 0 } else { size as u8 };
    buf.extend_from_slice(&[dim, dim, 0, 0]);
    buf.extend_from_slice(&1u16.to_le_bytes()); // planes
    buf.extend_from_slice(&32u16.to_le_bytes()); // bits
    buf.extend_from_slice(&(bytes as u32).to_le_bytes());
}

fn write_icons(out_dir: &Path) -> PathBuf {
    let images: Vec<Vec<u8>> = SIZES.iter().map(|&s| dib(s)).collect();
    let count = SIZES.len() as u16;

    // .ico file
    let mut ico = Vec::new();
    for v in [0u16, 1, count] {
        ico.extend_from_slice(&v.to_le_bytes());
    }
    let mut offset = 6 + 16 * images.len();
    for (size, img) in SIZES.iter().zip(&images) {
        dir_entry_head(&mut ico, *size, img.len());
        ico.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += img.len();
    }
    for img in &images {
        ico.extend_from_slice(img);
    }

    // .res: empty marker entry, one RT_ICON per size, then the RT_GROUP_ICON.
    const RT_ICON: u16 = 3;
    const RT_GROUP_ICON: u16 = 14;
    let mut res = Vec::new();
    resource(&mut res, 0, 0, 0, &[]);
    for (i, img) in images.iter().enumerate() {
        resource(&mut res, RT_ICON, i as u16 + 1, 0x1010, img); // MOVEABLE | DISCARDABLE
    }
    let mut group = Vec::new();
    for v in [0u16, 1, count] {
        group.extend_from_slice(&v.to_le_bytes());
    }
    for (i, (size, img)) in SIZES.iter().zip(&images).enumerate() {
        dir_entry_head(&mut group, *size, img.len());
        group.extend_from_slice(&(i as u16 + 1).to_le_bytes());
    }
    resource(&mut res, RT_GROUP_ICON, 1, 0x1030, &group);

    let res_path = out_dir.join("icon.res");
    std::fs::write(&res_path, res).expect("write icon.res");
    // target\<profile>\onlyclean-tray.ico, next to the executables: the
    // parent of the `build` folder that holds OUT_DIR (its depth below
    // `build` changed between cargo versions).
    if let Some(profile_dir) = out_dir
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(Path::parent)
    {
        let _ = std::fs::write(profile_dir.join("onlyclean-tray.ico"), &ico);
    }
    res_path
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon_art.rs");
    println!("cargo:rerun-if-changed=lang");
    slint_build::compile_with_config(
        "ui/main.slint",
        slint_build::CompilerConfiguration::new()
            .with_style("fluent".into())
            // Source strings are Italian; lang/en/LC_MESSAGES/onlyclean-tray.po
            // has the English ones, without contexts.
            .with_bundled_translations("lang/")
            .with_default_translation_context(slint_build::DefaultTranslationContext::None),
    )
    .expect("Slint UI");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
        let res = write_icons(&out_dir);
        println!("cargo:rustc-link-arg-bins={}", res.display());
    }
}
