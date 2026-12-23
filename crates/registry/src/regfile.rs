//! Reading and writing `.reg` files (format "Windows Registry Editor
//! Version 5.00", UTF-16LE with BOM), so backups also open in regedit.
//!
//! Values keep their exact type and bytes: plain strings and DWORDs are
//! written readably, everything else as `hex(type):` bytes.

use onlyclean_core::Hive;
use onlyclean_i18n::t;

const HEADER: &str = "Windows Registry Editor Version 5.00";
const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_DWORD: u32 = 4;

/// One value: name (`""` for the default value), type and raw bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    pub name: String,
    pub vtype: u32,
    pub bytes: Vec<u8>,
}

/// One key section: `[HKEY_...\path]` and its values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub hive: Hive,
    pub path: String,
    pub values: Vec<Value>,
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The text of a REG_SZ value when it can be written as `"..."` and read
/// back to the same bytes: UTF-16, one final NUL, no other NUL, no newline.
fn plain_string(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    let (last, body) = units.split_last()?;
    if *last != 0 || body.contains(&0) {
        return None;
    }
    let s = String::from_utf16(body).ok()?;
    (!s.contains(['\r', '\n'])).then_some(s)
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn value_line(v: &Value) -> String {
    let name = if v.name.is_empty() {
        "@".to_string()
    } else {
        format!("\"{}\"", escape(&v.name))
    };
    let data = match v.vtype {
        REG_SZ if plain_string(&v.bytes).is_some() => {
            format!(
                "\"{}\"",
                escape(&plain_string(&v.bytes).unwrap_or_default())
            )
        }
        REG_DWORD if v.bytes.len() == 4 => {
            let n = u32::from_le_bytes([v.bytes[0], v.bytes[1], v.bytes[2], v.bytes[3]]);
            format!("dword:{n:08x}")
        }
        REG_BINARY => format!("hex:{}", hex(&v.bytes)),
        t => format!("hex({t:x}):{}", hex(&v.bytes)),
    };
    format!("{name}={data}")
}

/// The whole file as text; `comment` goes on a `;` line after the header.
pub fn write(sections: &[Section], comment: &str) -> String {
    let mut out = format!("{HEADER}\r\n\r\n");
    for line in comment.lines() {
        out.push_str(&format!("; {line}\r\n"));
    }
    if !comment.is_empty() {
        out.push_str("\r\n");
    }
    for s in sections {
        out.push_str(&format!("[{}\\{}]\r\n", s.hive.long(), s.path));
        for v in &s.values {
            out.push_str(&value_line(v));
            out.push_str("\r\n");
        }
        out.push_str("\r\n");
    }
    out
}

/// UTF-16LE with BOM, as regedit writes it.
pub fn encode(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    for u in text.encode_utf16() {
        bytes.extend_from_slice(&u.to_le_bytes());
    }
    bytes
}

/// Text of a `.reg` file: UTF-16LE with BOM, or UTF-8.
pub fn decode(bytes: &[u8]) -> Result<String, String> {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        if !rest.len().is_multiple_of(2) {
            return Err(t!("file UTF-16 troncato", "truncated UTF-16 file"));
        }
        let units: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16(&units).map_err(|e| e.to_string())
    } else {
        let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
        Ok(text.trim_start_matches('\u{feff}').to_string())
    }
}

/// Reads a quoted string starting after the opening `"`; returns the text
/// and the rest after the closing `"`.
fn quoted(s: &str) -> Result<(String, &str), String> {
    let mut out = String::new();
    let mut chars = s.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some((_, e @ ('\\' | '"'))) => out.push(e),
                other => {
                    return Err(t!(
                        "escape non valido: {other:?}",
                        "invalid escape: {other:?}"
                    ));
                }
            },
            '"' => return Ok((out, &s[i + 1..])),
            c => out.push(c),
        }
    }
    Err(t!("virgolette non chiuse", "unclosed quotes"))
}

fn parse_hex(s: &str) -> Result<Vec<u8>, String> {
    s.split(',')
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(|b| {
            u8::from_str_radix(b, 16).map_err(|_| t!("byte non valido: {b}", "invalid byte: {b}"))
        })
        .collect()
}

fn parse_value(line: &str) -> Result<Value, String> {
    let (name, rest) = if let Some(rest) = line.strip_prefix('@') {
        (String::new(), rest)
    } else if let Some(rest) = line.strip_prefix('"') {
        quoted(rest)?
    } else {
        return Err(t!("riga non valida: {line}", "invalid line: {line}"));
    };
    let data = rest
        .trim_start()
        .strip_prefix('=')
        .ok_or_else(|| t!("manca '=': {line}", "missing '=': {line}"))?
        .trim();
    let (vtype, bytes) = if let Some(s) = data.strip_prefix('"') {
        let (text, tail) = quoted(s)?;
        if !tail.trim().is_empty() {
            return Err(t!(
                "testo dopo la stringa: {line}",
                "text after the string: {line}"
            ));
        }
        let mut bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        bytes.extend_from_slice(&[0, 0]);
        (REG_SZ, bytes)
    } else if let Some(n) = data.strip_prefix("dword:") {
        let n = u32::from_str_radix(n.trim(), 16)
            .map_err(|_| t!("dword non valido: {n}", "invalid dword: {n}"))?;
        (REG_DWORD, n.to_le_bytes().to_vec())
    } else if let Some(h) = data.strip_prefix("hex:") {
        (REG_BINARY, parse_hex(h)?)
    } else if let Some(h) = data.strip_prefix("hex(") {
        let (t, bytes) = h
            .split_once("):")
            .ok_or_else(|| t!("tipo non valido: {line}", "invalid type: {line}"))?;
        let t = u32::from_str_radix(t, 16)
            .map_err(|_| t!("tipo non valido: {t}", "invalid type: {t}"))?;
        (t, parse_hex(bytes)?)
    } else if data == "-" {
        return Err(t!(
            "le cancellazioni (=-) non sono supportate",
            "deletions (=-) are not supported"
        ));
    } else {
        return Err(t!("dato non valido: {line}", "invalid data: {line}"));
    };
    Ok(Value { name, vtype, bytes })
}

fn parse_section(line: &str) -> Result<Section, String> {
    let inner = line
        .strip_prefix('[')
        .and_then(|l| l.strip_suffix(']'))
        .ok_or_else(|| t!("sezione non valida: {line}", "invalid section: {line}"))?;
    if inner.starts_with('-') {
        return Err(t!(
            "le cancellazioni di chiavi non sono supportate",
            "key deletions are not supported"
        ));
    }
    let (root, path) = inner
        .split_once('\\')
        .ok_or_else(|| t!("chiave non valida: {inner}", "invalid key: {inner}"))?;
    let hive = match root {
        "HKEY_LOCAL_MACHINE" => Hive::Hklm,
        "HKEY_CURRENT_USER" => Hive::Hkcu,
        other => {
            return Err(t!(
                "radice non supportata: {other}",
                "unsupported root: {other}"
            ));
        }
    };
    if path.split('\\').any(str::is_empty) {
        return Err(t!("chiave non valida: {inner}", "invalid key: {inner}"));
    }
    Ok(Section {
        hive,
        path: path.to_string(),
        values: Vec::new(),
    })
}

/// Parses a file written by [`write`] (or by regedit, without deletions).
pub fn parse(text: &str) -> Result<Vec<Section>, String> {
    // Join lines continued with a trailing backslash.
    let mut lines = Vec::new();
    let mut pending = String::new();
    for raw in text.lines() {
        let line = raw.trim_end();
        if let Some(head) = line.strip_suffix('\\')
            && (head.contains("hex") || !pending.is_empty())
        {
            pending.push_str(head.trim_start());
            continue;
        }
        pending.push_str(if pending.is_empty() {
            line
        } else {
            line.trim_start()
        });
        lines.push(std::mem::take(&mut pending));
    }
    if !pending.is_empty() {
        lines.push(pending);
    }

    let mut lines = lines.into_iter().map(|l| l.trim().to_string());
    match lines.find(|l| !l.is_empty()) {
        Some(h) if h == HEADER => {}
        _ => return Err(t!("intestazione .reg mancante", "missing .reg header")),
    }
    let mut sections: Vec<Section> = Vec::new();
    for line in lines {
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            sections.push(parse_section(&line)?);
        } else {
            let value = parse_value(&line)?;
            sections
                .last_mut()
                .ok_or_else(|| t!("valore fuori da una chiave", "value outside of a key"))?
                .values
                .push(value);
        }
    }
    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sz(s: &str) -> Vec<u8> {
        let mut b: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
        b.extend_from_slice(&[0, 0]);
        b
    }

    fn sample() -> Vec<Section> {
        vec![
            Section {
                hive: Hive::Hkcu,
                path: r"Software\OnlyClean-test\A".into(),
                values: vec![
                    Value {
                        name: String::new(),
                        vtype: 1,
                        bytes: sz(r#"C:\x "y"\z.exe"#),
                    },
                    Value {
                        name: r#"n\"q"#.into(),
                        vtype: 1,
                        bytes: sz("città"),
                    },
                    Value {
                        name: "d".into(),
                        vtype: 4,
                        bytes: 0x1234_abcdu32.to_le_bytes().to_vec(),
                    },
                    Value {
                        name: "b".into(),
                        vtype: 3,
                        bytes: vec![0, 1, 254, 255],
                    },
                    Value {
                        name: "e".into(),
                        vtype: 2,
                        bytes: sz("%TEMP%\\a"),
                    },
                    Value {
                        name: "m".into(),
                        vtype: 7,
                        bytes: b"a\0\0\0b\0\0\0\0\0".to_vec(),
                    },
                    Value {
                        name: "q".into(),
                        vtype: 11,
                        bytes: 7u64.to_le_bytes().to_vec(),
                    },
                    Value {
                        name: "nl".into(),
                        vtype: 1,
                        bytes: sz("a\r\nb"),
                    },
                    Value {
                        name: "nonul".into(),
                        vtype: 1,
                        bytes: b"a\0".to_vec(),
                    },
                    Value {
                        name: "empty".into(),
                        vtype: 3,
                        bytes: Vec::new(),
                    },
                ],
            },
            Section {
                hive: Hive::Hklm,
                path: r"SOFTWARE\X\Empty Key".into(),
                values: Vec::new(),
            },
        ]
    }

    #[test]
    fn round_trip_keeps_types_and_bytes() {
        let text = write(&sample(), "OnlyClean: 2 voci");
        let back = parse(&decode(&encode(&text)).unwrap()).unwrap();
        assert_eq!(back, sample());
        assert!(text.contains(r#"@="C:\\x \"y\"\\z.exe""#));
        assert!(text.contains("\"d\"=dword:1234abcd"));
        assert!(text.contains("\"nl\"=hex(1):"), "newline forces hex");
    }

    #[test]
    fn reads_regedit_continuation_lines() {
        let text = "Windows Registry Editor Version 5.00\r\n\r\n\
            [HKEY_CURRENT_USER\\Software\\T]\r\n\
            \"b\"=hex:01,02,\\\r\n  03,04\r\n\
            \"s\"=\"x\"\r\n";
        let s = parse(text).unwrap();
        assert_eq!(s[0].values[0].bytes, vec![1, 2, 3, 4]);
        assert_eq!(s[0].values[1].bytes, sz("x"));
    }

    #[test]
    fn refuses_what_it_cannot_restore_exactly() {
        let h = "Windows Registry Editor Version 5.00\r\n\r\n";
        assert!(parse("no header").is_err());
        assert!(parse(&format!("{h}[-HKEY_CURRENT_USER\\Software\\T]")).is_err());
        assert!(parse(&format!("{h}[HKEY_CLASSES_ROOT\\x]")).is_err());
        assert!(parse(&format!("{h}[HKEY_CURRENT_USER\\Software\\T]\r\n\"a\"=-")).is_err());
        assert!(
            parse(&format!("{h}\"a\"=\"b\"")).is_err(),
            "value outside a key"
        );
        assert!(parse(&format!("{h}[HKEY_CURRENT_USER\\a\\\\b]")).is_err());
    }
}
