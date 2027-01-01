//! Writing sets of files in the formats `ua` supports.
//!
//! Paths are written as the bytes they are, except in JSON, which must be
//! valid UTF-8: a name that is not is written as `{"bytes": [..]}` rather than
//! altered, so that a consumer never acts on the wrong file.

use std::io::{self, Write};
use std::path::PathBuf;

use crate::finder::Set;

/// An output format.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    /// One set per line, names separated by a separator.
    #[default]
    Text,
    /// One name per line, sets separated by a blank line.
    Fdupes,
    /// One array of sets.
    Json,
    /// One JSON object per set per line.
    Ndjson,
    /// A header and one row per file.
    Csv,
}

impl std::str::FromStr for Format {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        match name {
            "text" => Ok(Self::Text),
            "fdupes" => Ok(Self::Fdupes),
            "json" => Ok(Self::Json),
            "ndjson" => Ok(Self::Ndjson),
            "csv" => Ok(Self::Csv),
            _ => Err(format!("unknown format: {name}")),
        }
    }
}

/// How to write the result.
#[derive(Clone, Debug)]
pub struct Style {
    /// Which format.
    pub format: Format,
    /// Between names in [`Format::Text`].
    pub separator: Vec<u8>,
    /// Ends each line in [`Format::Text`] and [`Format::Fdupes`].
    pub terminator: u8,
}

/// Writes `sets`, whose members index `paths`.
pub fn write(
    mut out: impl Write,
    style: &Style,
    paths: &[PathBuf],
    sets: &[Set],
) -> io::Result<()> {
    let name = |index: usize| paths[index].as_os_str().as_encoded_bytes();
    let end = [style.terminator];
    match style.format {
        Format::Text => {
            for set in sets {
                if let Some(digest) = set.digest {
                    write!(out, "{digest}")?;
                    out.write_all(&style.separator)?;
                }
                for (n, &index) in set.members.iter().enumerate() {
                    if n > 0 {
                        out.write_all(&style.separator)?;
                    }
                    out.write_all(name(index))?;
                }
                out.write_all(&end)?;
                // With NUL separators an empty record marks the end of a set.
                if style.terminator == 0 && style.separator == [0] {
                    out.write_all(&end)?;
                }
            }
        }
        Format::Fdupes => {
            for set in sets {
                for &index in &set.members {
                    out.write_all(name(index))?;
                    out.write_all(&end)?;
                }
                out.write_all(&end)?;
            }
        }
        Format::Json => {
            out.write_all(b"[")?;
            for (n, set) in sets.iter().enumerate() {
                out.write_all(if n > 0 { b",\n " } else { b"\n " })?;
                json_set(&mut out, paths, set)?;
            }
            out.write_all(b"\n]\n")?;
        }
        Format::Ndjson => {
            for set in sets {
                json_set(&mut out, paths, set)?;
                out.write_all(b"\n")?;
            }
        }
        Format::Csv => {
            let hashed = sets.iter().any(|s| s.digest.is_some());
            out.write_all(if hashed {
                b"set,md5,path\n"
            } else {
                b"set,path\n"
            })?;
            for (n, set) in sets.iter().enumerate() {
                for &index in &set.members {
                    write!(out, "{},", n + 1)?;
                    if let Some(digest) = set.digest {
                        write!(out, "{digest},")?;
                    }
                    csv_field(&mut out, name(index))?;
                    out.write_all(b"\n")?;
                }
            }
        }
    }
    out.flush()
}

fn json_set(out: &mut impl Write, paths: &[PathBuf], set: &Set) -> io::Result<()> {
    out.write_all(b"{")?;
    if let Some(digest) = set.digest {
        write!(out, "\"md5\":\"{digest}\",")?;
    }
    out.write_all(b"\"files\":[")?;
    for (n, &index) in set.members.iter().enumerate() {
        if n > 0 {
            out.write_all(b",")?;
        }
        match paths[index].to_str() {
            Some(text) => json_string(out, text)?,
            None => {
                out.write_all(b"{\"bytes\":[")?;
                let bytes = paths[index].as_os_str().as_encoded_bytes();
                for (n, byte) in bytes.iter().enumerate() {
                    let comma = if n > 0 { "," } else { "" };
                    write!(out, "{comma}{byte}")?;
                }
                out.write_all(b"]}")?;
            }
        }
    }
    out.write_all(b"]}")
}

fn json_string(out: &mut impl Write, text: &str) -> io::Result<()> {
    out.write_all(b"\"")?;
    for c in text.chars() {
        match c {
            '"' => out.write_all(b"\\\"")?,
            '\\' => out.write_all(b"\\\\")?,
            c if u32::from(c) < 0x20 => write!(out, "\\u{:04x}", u32::from(c))?,
            c => write!(out, "{c}")?,
        }
    }
    out.write_all(b"\"")
}

/// RFC 4180 quoting.
fn csv_field(out: &mut impl Write, field: &[u8]) -> io::Result<()> {
    if !field
        .iter()
        .any(|b| matches!(b, b',' | b'"' | b'\r' | b'\n'))
    {
        return out.write_all(field);
    }
    out.write_all(b"\"")?;
    for (n, part) in field.split(|&b| b == b'"').enumerate() {
        if n > 0 {
            out.write_all(b"\"\"")?;
        }
        out.write_all(part)?;
    }
    out.write_all(b"\"")
}
