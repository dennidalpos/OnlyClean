//! Embeds the event log message table in `onlyclean-service.exe`, so the
//! service is its own `EventMessageFile` and does not depend on .NET.
//!
//! The table is what `mc.exe` would produce for three messages that are just
//! `%1` (ids 1 = information, 2 = warning, 3 = error, matching
//! `win::EventLog::write`). It is written here as a compiled `.res` file,
//! which `link.exe` accepts directly, so the build needs neither mc.exe nor
//! rc.exe (the Windows SDK) on the build machine.

use std::path::PathBuf;

/// Event ids and their text; must stay in step with `src/win.rs`.
const MESSAGES: [(u32, &str); 3] = [(1, "%1\r\n"), (2, "%1\r\n"), (3, "%1\r\n")];

const RT_MESSAGETABLE: u16 = 11;
const LANG_NEUTRAL: u16 = 0;

fn pad4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

/// MESSAGE_RESOURCE_DATA with one block of consecutive ids, Unicode entries.
fn message_table() -> Vec<u8> {
    let low = MESSAGES[0].0;
    let high = MESSAGES[MESSAGES.len() - 1].0;
    assert_eq!(
        (high - low + 1) as usize,
        MESSAGES.len(),
        "ids must be consecutive"
    );
    let mut out = Vec::new();
    out.extend_from_slice(&1u32.to_le_bytes()); // NumberOfBlocks
    out.extend_from_slice(&low.to_le_bytes());
    out.extend_from_slice(&high.to_le_bytes());
    out.extend_from_slice(&16u32.to_le_bytes()); // OffsetToEntries: 4 + 12
    for (_, text) in MESSAGES {
        let mut entry: Vec<u8> = text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        pad4(&mut entry);
        let length = u16::try_from(entry.len() + 4).expect("short message");
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes()); // Flags: Unicode
        out.extend_from_slice(&entry);
    }
    out
}

/// One RESOURCEHEADER + data, with numeric type and name.
fn resource(buf: &mut Vec<u8>, ty: u16, name: u16, flags: u16, lang: u16, data: &[u8]) {
    buf.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    buf.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    for v in [0xFFFF, ty, 0xFFFF, name] {
        buf.extend_from_slice(&u16::to_le_bytes(v));
    }
    buf.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    buf.extend_from_slice(&flags.to_le_bytes());
    buf.extend_from_slice(&lang.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // Version
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(data);
    pad4(buf);
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let mut res = Vec::new();
    // A .res file starts with an empty entry that marks the format.
    resource(&mut res, 0, 0, 0, 0, &[]);
    // MOVEABLE | PURE, as rc.exe writes it.
    resource(
        &mut res,
        RT_MESSAGETABLE,
        1,
        0x0030,
        LANG_NEUTRAL,
        &message_table(),
    );
    let path = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR")).join("messages.res");
    std::fs::write(&path, res).expect("write messages.res");
    println!("cargo:rustc-link-arg-bins={}", path.display());
}
