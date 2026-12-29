//! `ua`: find sets of identical files.

use std::ffi::OsString;
use std::io::{self, BufWriter, ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use ua::cli::{self, Common};
use ua::finder::{find, Config, Report, DEFAULT_SAMPLE};

const HELP: &str = "\
ua [OPTION]... [FILE]...

where OPTION is
  -r:         search directories (symbolic links in them are not followed)
  -i:         ignore case
  -w:         ignore white space
  -n:         do not group by file size
  -v:         verbose output (prints stuff to stderr), verbose help
  -m <max>:   consider only the first <max> bytes
  -2:         hash the first <max> bytes first, then whole files (needs -m)
  -s <sep>:   separator (default SPACE)
  -p:         also print the MD5 hash
  -0:         NUL terminated input and output; separator defaults to NUL
  -j <n>:     number of threads (default: 4 per CPU, max 32)
  -b <bsize>: accepted for compatibility, has no effect
  -h:         this help (-vh more verbose help)
  -           read file names from stdin
";

const VERBOSE_HELP: &str = "
Each output line is one set of identical files, separated by <sep>. With -p
the first column is the MD5 of the content, which matches md5sum unless -i,
-w or -m are set. With -0 each path ends with NUL and each set ends with one
more NUL.

Files are grouped by size, then by a hash of their first and last few KiB, and
only the survivors are read in full. Two candidates are compared byte by byte.
Unreadable files are skipped (-v reports them).

-m <max> without -2 means files are identical if their first <max> bytes are,
whatever their length. With -2 the whole files are compared and <max> only sets
the size of the first stage. With -w, <max> counts non-white bytes.

Examples.

  $ ua -r ~
  $ find ~ -type f -newer stamp | ua -
  $ find ~ -type f -print0 | ua -0 - | xargs -0 ...
  $ find /usr/include -name '*.h' | ua -wm256 -2s, -
";

struct Args {
    common: Common,
    config: Config,
    separator: OsString,
    paths: Vec<PathBuf>,
}

/// `None` means help was printed and there is nothing left to do.
fn arguments() -> Result<Option<Args>, String> {
    let spec = format!("{}m:s:2ph", Common::SPEC);
    let (options, operands) = cli::parse(std::env::args_os().skip(1), &spec)?;

    let mut common = Common::default();
    let mut separator = None;
    let (mut limit, mut two_stage, mut md5) = (0, false, false);
    for opt in options {
        if common.apply(&opt)? {
            continue;
        }
        match opt.name {
            'm' => limit = cli::number(&opt.value.unwrap_or_default())?,
            's' => separator = opt.value,
            '2' => two_stage = true,
            'p' => md5 = true,
            _ => {
                let mut help = String::from(HELP);
                if common.verbose {
                    help.push_str(VERBOSE_HELP);
                }
                print!("{help}\nversion: {}\n", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
        }
    }
    if two_stage && limit == 0 {
        return Err("the two stage algorithm requires -m".into());
    }

    let config = Config {
        normalise: common.normalise,
        limit: (limit > 0 && !two_stage).then_some(limit),
        by_size: !common.ignore_size,
        sample: if two_stage { limit } else { DEFAULT_SAMPLE },
        md5,
    };
    let separator = separator.unwrap_or_else(|| if common.nul { "\0" } else { " " }.into());
    let paths = common.paths(operands)?;
    Ok(Some(Args {
        common,
        config,
        separator,
        paths,
    }))
}

fn print(args: &Args, report: &Report, mut out: impl Write) -> io::Result<()> {
    let separator = args.separator.as_encoded_bytes();
    for set in &report.sets {
        if let Some(digest) = set.digest {
            write!(out, "{digest}")?;
            out.write_all(separator)?;
        }
        for (n, &index) in set.members.iter().enumerate() {
            if n > 0 {
                out.write_all(separator)?;
            }
            out.write_all(args.paths[index].as_os_str().as_encoded_bytes())?;
        }
        out.write_all(&[args.common.terminator()])?;
        // In -0 mode an empty record marks the end of a set.
        if args.common.nul && separator == b"\0" {
            out.write_all(b"\0")?;
        }
    }
    out.flush()
}

fn run(mut args: Args) -> Result<(), String> {
    args.common.start_threads()?;
    args.paths = args.common.expand(args.paths);
    let mut report = find(&args.paths, &args.config);

    if args.common.verbose {
        report.skipped.sort_by_key(|s| s.index);
        for skipped in &report.skipped {
            eprintln!(
                "Skipping {}, {}",
                args.paths[skipped.index].display(),
                skipped.error
            );
        }
    }

    match print(&args, &report, BufWriter::new(io::stdout().lock())) {
        // The reader went away, as in `ua ... | head`.
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(format!("writing output: {e}")),
        _ => Ok(()),
    }
}

fn main() -> ExitCode {
    if std::env::args_os().len() <= 1 {
        print!("{HELP}\nversion: {}\n", env!("CARGO_PKG_VERSION"));
        return ExitCode::FAILURE;
    }
    let result = arguments().and_then(|args| args.map_or(Ok(()), run));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("ua: {message}\nType ua -h for options.");
            ExitCode::FAILURE
        }
    }
}
