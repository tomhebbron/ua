//! Argument parsing and path input shared by `ua` and `kua`.
//!
//! The parser follows POSIX `getopt`, as the original did: options cluster
//! (`-iw`), values may be attached or separate (`-m256`, `-m 256`), `--` ends
//! the options and the first operand ends them too.

use std::ffi::{OsStr, OsString};
use std::io::{self, BufRead};
use std::path::PathBuf;

use crate::content::Normalise;
use crate::walk;

/// One parsed option.
#[derive(Debug, PartialEq, Eq)]
pub struct Opt {
    /// The option letter.
    pub name: char,
    /// Its value, for letters that take one.
    pub value: Option<OsString>,
}

/// Splits `args` into options and operands. `spec` is a `getopt` string: each
/// letter is an option, and a following `:` means it takes a value.
pub fn parse(
    args: impl IntoIterator<Item = OsString>,
    spec: &str,
) -> Result<(Vec<Opt>, Vec<OsString>), String> {
    let mut args = args.into_iter();
    let mut options = Vec::new();
    let mut operands = Vec::new();

    while let Some(arg) = args.next() {
        let bytes = arg.as_encoded_bytes();
        if bytes == b"--" {
            break;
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

/// Parses a byte count.
pub fn number(value: &OsStr) -> Result<u64, String> {
    value
        .to_str()
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| format!("invalid number: {}", value.to_string_lossy()))
}

/// Settings common to both programs.
#[derive(Debug, Default)]
pub struct Common {
    /// `-i` and `-w`.
    pub normalise: Normalise,
    /// `-v`.
    pub verbose: bool,
    /// `-r`: search directories.
    pub recursive: bool,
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
            'r' => self.recursive = true,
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
            .num_threads(match self.threads {
                0 => default_threads(),
                n => n,
            })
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

    /// With `-r`, replaces directories in `paths` by the files under them,
    /// reporting unreadable ones if `-v` is set. Call after
    /// [`Common::start_threads`], as the search is parallel.
    pub fn expand(&self, paths: Vec<PathBuf>) -> Vec<PathBuf> {
        if !self.recursive {
            return paths;
        }
        let found = walk::expand(paths);
        if self.verbose {
            for (path, error) in &found.errors {
                eprintln!("Skipping {}, {error}", path.display());
            }
        }
        found.files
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

/// The default thread count: four per CPU, at most 32. Threads here spend much
/// of their time waiting for the disk, and on solid state storage more requests
/// in flight means more throughput. On a spinning disk use `-j1`.
pub fn default_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().saturating_mul(4).min(32))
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
            parse(args(&["-2m256", "-s", ",", "-s=", "-", "-x"]), "2m:s:").unwrap();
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
        assert!(parse(args(&["-q"]), "i").is_err());
        assert!(parse(args(&["-m"]), "m:").is_err());
    }

    #[test]
    fn reads_long_and_unterminated_lines() {
        let long = "x".repeat(5000);
        let input = format!("a\n\n{long}\nlast");
        let paths = read_paths(input.as_bytes(), b'\n').unwrap();
        assert_eq!(paths, [PathBuf::from("a"), long.into(), "last".into()]);
    }
}
