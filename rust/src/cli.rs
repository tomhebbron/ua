//! Argument parsing and path input shared by `ua` and `kua`.
//!
//! The parser follows POSIX `getopt`, as the original did: options cluster
//! (`-iw`), values may be attached or separate (`-m256`, `-m 256`), `--` ends
//! the options and the first operand ends them too. Long options take their
//! value as `--min=1M` or `--min 1M`.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead};
use std::path::PathBuf;

use globset::{Glob, GlobSetBuilder};
use regex::bytes::Regex;

use crate::content::Normalise;
use crate::sys;
use crate::walk;

/// One parsed option.
#[derive(Debug, PartialEq, Eq)]
pub struct Opt {
    /// The option letter.
    pub name: char,
    /// Its value, for letters that take one.
    pub value: Option<OsString>,
}

/// A long option: its name, the letter reported for it, and whether it takes a
/// value.
pub type Long = (&'static str, char, bool);

/// Long options shared by both programs. The letters are internal: they are not
/// accepted as short options unless also in the `getopt` string.
pub const LONG: &[Long] = &[
    ("recursive", 'r', false),
    ("depth", 'D', true),
    ("min", 'A', true),
    ("max", 'X', true),
    ("no-empty", 'E', false),
    ("name", 'G', true),
    ("regex", 'R', true),
    ("skip-links", 'L', false),
    ("threads", 'j', true),
    ("null", '0', false),
    ("verbose", 'v', false),
    ("help", 'h', false),
    ("version", 'Z', false),
];

/// Splits `args` into options and operands. `spec` is a `getopt` string: each
/// letter is an option, and a following `:` means it takes a value.
pub fn parse(
    args: impl IntoIterator<Item = OsString>,
    spec: &str,
    long: &[Long],
) -> Result<(Vec<Opt>, Vec<OsString>), String> {
    let mut args = args.into_iter();
    let mut options = Vec::new();
    let mut operands = Vec::new();

    while let Some(arg) = args.next() {
        let bytes = arg.as_encoded_bytes();
        if bytes == b"--" {
            break;
        }
        if let Some(text) = bytes.strip_prefix(b"--") {
            let (name, attached) = match text.iter().position(|&b| b == b'=') {
                Some(at) => (&text[..at], Some(&text[at + 1..])),
                None => (text, None),
            };
            let &(found, letter, takes_value) = long
                .iter()
                .find(|l| l.0.as_bytes() == name)
                .ok_or_else(|| format!("unrecognised option '{}'", arg.to_string_lossy()))?;
            let value = match (takes_value, attached) {
                (true, Some(value)) => Some(os_string(value.to_vec())),
                (true, None) => Some(
                    args.next()
                        .ok_or_else(|| format!("option --{found} requires an argument"))?,
                ),
                (false, None) => None,
                (false, Some(_)) => return Err(format!("option --{found} takes no argument")),
            };
            options.push(Opt {
                name: letter,
                value,
            });
            continue;
        }
        if bytes.len() < 2 || bytes[0] != b'-' {
            operands.push(arg);
            break;
        }
        for (at, &letter) in bytes.iter().enumerate().skip(1) {
            let name = char::from(letter);
            let found = spec
                .find(name)
                .filter(|_| letter != b':')
                .ok_or_else(|| format!("invalid option -- '{name}'"))?;
            if !spec[found + 1..].starts_with(':') {
                options.push(Opt { name, value: None });
                continue;
            }
            let attached = &bytes[at + 1..];
            let value = if attached.is_empty() {
                args.next()
                    .ok_or_else(|| format!("option requires an argument -- '{name}'"))?
            } else {
                os_string(attached.to_vec())
            };
            options.push(Opt {
                name,
                value: Some(value),
            });
            break;
        }
    }
    operands.extend(args);
    Ok((options, operands))
}

/// Parses a non-negative number.
pub fn number(value: &OsStr) -> Result<u64, String> {
    value
        .to_str()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("invalid number: {}", value.to_string_lossy()))
}

/// Parses a byte count with an optional unit: `k`, `M`, `G`, `T` (or `KB`, ...)
/// are powers of 1000, `KiB`, `MiB`, ... powers of 1024.
pub fn size(value: &OsStr) -> Result<u64, String> {
    let invalid = || format!("invalid size: {}", value.to_string_lossy());
    let text = value.to_str().ok_or_else(invalid)?;
    let split = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    let (digits, unit) = text.split_at(split);
    let unit = unit.to_ascii_lowercase();
    let (prefix, base) = match unit.strip_suffix("ib") {
        Some(prefix) => (prefix, 1024u64),
        None => (unit.strip_suffix('b').unwrap_or(&unit), 1000),
    };
    let power = match prefix {
        "" if base == 1000 => 0,
        "k" => 1,
        "m" => 2,
        "g" => 3,
        "t" => 4,
        _ => return Err(invalid()),
    };
    digits
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(base.pow(power)))
        .ok_or_else(invalid)
}

/// Settings common to both programs.
#[derive(Debug, Default)]
pub struct Common {
    /// `-i` and `-w`.
    pub normalise: Normalise,
    /// `-v`.
    pub verbose: bool,
    /// What to include: `-r`, `--depth`, the filters and `--skip-links`.
    pub walk: walk::Options,
    globs: Vec<Glob>,
    /// `-n`, inverted.
    pub ignore_size: bool,
    /// `-0`: paths are NUL terminated on input and output.
    pub nul: bool,
    /// `-j`: number of threads, 0 for the default (see [`default_threads`]).
    pub threads: usize,
}

impl Common {
    /// The `getopt` letters handled by [`Common::apply`].
    pub const SPEC: &'static str = "iwvn0rj:b:";

    /// Applies a shared option. Returns `false` if `opt` is not one.
    pub fn apply(&mut self, opt: &Opt) -> Result<bool, String> {
        let value = opt.value.as_deref().unwrap_or_default();
        match opt.name {
            'i' => self.normalise.ignore_case = true,
            'w' => self.normalise.ignore_space = true,
            'v' => self.verbose = true,
            'n' => self.ignore_size = true,
            '0' => self.nul = true,
            'r' => self.walk.recursive = true,
            'D' => {
                self.walk.recursive = true;
                self.walk.max_depth = Some(usize::try_from(number(value)?).unwrap_or(usize::MAX));
            }
            'A' => self.walk.filter.min = Some(size(value)?.max(self.walk.filter.min.unwrap_or(0))),
            'E' => self.walk.filter.min = Some(self.walk.filter.min.unwrap_or(0).max(1)),
            'X' => self.walk.filter.max = Some(size(value)?),
            'G' => {
                let pattern = value.to_str().ok_or("--name must be UTF-8")?;
                self.globs
                    .push(Glob::new(pattern).map_err(|e| e.to_string())?);
            }
            'R' => {
                let pattern = value.to_str().ok_or("--regex must be UTF-8")?;
                self.walk.filter.regex = Some(Regex::new(pattern).map_err(|e| e.to_string())?);
            }
            'L' => self.walk.skip_links = true,
            'j' => {
                self.threads = usize::try_from(number(value)?)
                    .ok()
                    .filter(|n| (1..=1024).contains(n))
                    .ok_or("-j must be between 1 and 1024")?;
            }
            // Accepted for compatibility; buffers are now sized automatically.
            'b' => {
                if number(value)? == 0 {
                    return Err("invalid buffer size 0".into());
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Sizes the global thread pool. Call once, before any parallel work.
    pub fn start_threads(&self) -> Result<(), String> {
        rayon::ThreadPoolBuilder::new()
            .num_threads(
                match self.threads {
                    0 => default_threads(),
                    n => n,
                }
                .min(sys::thread_limit()),
            )
            .build_global()
            .map_err(|e| e.to_string())
    }

    /// The paths named by `operands`: themselves, or if the only operand is
    /// `-`, one per line of standard input.
    pub fn paths(&self, operands: Vec<OsString>) -> Result<Vec<PathBuf>, String> {
        match operands.first() {
            Some(first) if first == "-" => {
                if operands.len() > 1 {
                    return Err("spurious arguments after -".into());
                }
                let terminator = if self.nul { 0 } else { b'\n' };
                read_paths(io::stdin().lock(), terminator)
                    .map_err(|e| format!("reading standard input: {e}"))
            }
            _ => Ok(operands.into_iter().map(PathBuf::from).collect()),
        }
    }

    /// Lists and examines the files named by `paths`, reporting unreadable
    /// directories if `-v` is set. Call after [`Common::start_threads`], as the
    /// search is parallel.
    pub fn list(&mut self, paths: Vec<PathBuf>) -> Result<walk::Listing, String> {
        if !self.globs.is_empty() {
            let mut set = GlobSetBuilder::new();
            self.globs.drain(..).for_each(|glob| {
                set.add(glob);
            });
            self.walk.filter.names = Some(set.build().map_err(|e| e.to_string())?);
        }
        let listing = walk::list(paths, &self.walk);
        if self.verbose {
            for (path, error) in &listing.errors {
                eprintln!("Skipping {}, {error}", path.display());
            }
        }
        Ok(listing)
    }

    /// The byte that ends each output record.
    pub fn terminator(&self) -> u8 {
        if self.nul {
            0
        } else {
            b'\n'
        }
    }
}

/// The default thread count: 32 per CPU, at most 128. These threads mostly wait
/// for the disk, and on solid state storage more requests in flight means more
/// throughput. On a spinning disk use `-j1`.
pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().saturating_mul(32).min(128))
}

/// Reads terminated paths of any length. Empty records are ignored.
fn read_paths(input: impl BufRead, terminator: u8) -> io::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for record in input.split(terminator) {
        let record = record?;
        if !record.is_empty() {
            paths.push(PathBuf::from(os_string(record)));
        }
    }
    Ok(paths)
}

/// File names are bytes on Unix and need not be UTF-8.
#[cfg(unix)]
fn os_string(bytes: Vec<u8>) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes)
}

#[cfg(not(unix))]
fn os_string(bytes: Vec<u8>) -> OsString {
    String::from_utf8_lossy(&bytes).into_owned().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_like_getopt() {
        let (options, operands) =
            parse(args(&["-2m256", "-s", ",", "-s=", "-", "-x"]), "2m:s:", &[]).unwrap();
        let got: Vec<_> = options
            .iter()
            .map(|o| (o.name, o.value.as_ref().map(|v| v.to_str().unwrap())))
            .collect();
        assert_eq!(
            got,
            [
                ('2', None),
                ('m', Some("256")),
                ('s', Some(",")),
                ('s', Some("="))
            ]
        );
        assert_eq!(operands, args(&["-", "-x"]));
        assert!(parse(args(&["-q"]), "i", &[]).is_err());
        assert!(parse(args(&["-m"]), "m:", &[]).is_err());
    }

    #[test]
    fn parses_long_options_and_sizes() {
        let (options, operands) = parse(
            args(&["--min=2k", "--name", "*.c", "--null", "d"]),
            "",
            LONG,
        )
        .unwrap();
        let letters: Vec<char> = options.iter().map(|o| o.name).collect();
        assert_eq!(letters, ['A', 'G', '0']);
        assert_eq!(operands, args(&["d"]));
        assert!(parse(args(&["--null=1"]), "", LONG).is_err());
        assert!(parse(args(&["-A"]), "", LONG).is_err());
        for (text, bytes) in [("7", 7), ("2k", 2000), ("2KB", 2000), ("3MiB", 3 << 20)] {
            assert_eq!(size(OsStr::new(text)), Ok(bytes), "{text}");
        }
        for text in ["", "k", "1x", "1iB", "99999999T"] {
            assert!(size(OsStr::new(text)).is_err(), "{text}");
        }
    }

    #[test]
    fn reads_long_and_unterminated_lines() {
        let long = "x".repeat(5000);
        let input = format!("a\n\n{long}\nlast");
        let paths = read_paths(input.as_bytes(), b'\n').unwrap();
        assert_eq!(paths, [PathBuf::from("a"), long.into(), "last".into()]);
    }
}
