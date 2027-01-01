//! `ua`: find sets of identical files.

use std::ffi::OsString;
use std::io::{self, BufWriter, ErrorKind};
use std::path::PathBuf;
use std::process::ExitCode;

use ua::cli::{self, Common, Long};
use ua::finder::{find_listed, Config, Set, Skipped, DEFAULT_SAMPLE};
use ua::output::{self, Format, Style};

const HELP: &str = "\
ua [OPTION]... [FILE]...

Which files
  -r, --recursive       search directories (links inside them are not followed)
      --depth <n>       search n levels: 1 is the files in a named directory
      --min <size>      ignore smaller files (e.g. 4096, 10k, 1MiB)
      --max <size>      ignore larger files
      --no-empty        ignore empty files
      --name <glob>     only names matching a glob (repeatable)
      --regex <re>      only names matching a regular expression
      --skip-links      count a file once, however many names it has
  -                     read file names from stdin

What counts as identical
  -i                    ignore case
  -w                    ignore white space
  -m <max>              consider only the first <max> bytes
  -2                    sample <max> bytes first, then whole files (needs -m)
  -n                    do not group by file size
      --verify          confirm every set byte by byte

What to report
      --unique          files with no duplicate
      --more-than <n>   sets of more than n files (default 1)
      --fewer-than <n>  sets of fewer than n files, single files included
      --format <f>      text, fdupes, json, ndjson or csv
  -s <sep>              separator in text format (default SPACE)
  -p                    also print the MD5 hash
  -0, --null            NUL terminated input and output

Other
  -j, --threads <n>     number of threads (default: 32 per CPU, max 128)
  -b <bsize>            accepted for compatibility, has no effect
  -v, --verbose         report skipped files on stderr; with -h, more help
  -h, --help            this help
      --version         version
";

const VERBOSE_HELP: &str = "
In text format each line is one set of identical files, separated by <sep>.
With -p the first column is the MD5 of the content, which matches md5sum unless
-i, -w or -m are set. With -0 each path ends with NUL and each set ends with
one more NUL. Names containing the separator are ambiguous in text format: use
-0 or --format json.

Files are grouped by size, then by a hash of their first and last few KiB, and
only the survivors are read in full. Two candidates are compared byte by byte;
larger sets are matched by BLAKE3 hash unless --verify is given. Unreadable
files are skipped (-v reports them).

-m <max> without -2 means files are identical if their first <max> bytes are,
whatever their length. With -2 the whole files are compared and <max> only sets
the size of the first stage. With -w, <max> counts non-white bytes.

Examples.

  $ ua -r ~
  $ ua -r --name '*.jpg' --name '*.JPG' ~/Pictures
  $ ua -r0 . | xargs -0 ...
  $ find /usr/include -name '*.h' | ua -wm256 -2s, -
";

const LONG: &[Long] = &[
    ("verify", 'V', false),
    ("unique", 'U', false),
    ("more-than", 'M', true),
    ("fewer-than", 'F', true),
    ("format", 'O', true),
];

struct Args {
    common: Common,
    config: Config,
    style: Style,
    /// Report sets whose number of files is in this range.
    count: (u64, u64),
    paths: Vec<PathBuf>,
}

fn help(verbose: bool) {
    let more = if verbose { VERBOSE_HELP } else { "" };
    print!("{HELP}{more}\nversion: {}\n", env!("CARGO_PKG_VERSION"));
}

/// `None` means help was printed and there is nothing left to do.
fn arguments() -> Result<Option<Args>, String> {
    let spec = format!("{}m:s:2ph", Common::SPEC);
    let long = [cli::LONG, LONG].concat();
    let (options, operands) = cli::parse(std::env::args_os().skip(1), &spec, &long)?;

    let mut common = Common::default();
    let mut separator: Option<OsString> = None;
    let mut format = Format::Text;
    let (mut more_than, mut fewer_than) = (None, None);
    let (mut limit, mut two_stage, mut md5, mut verify) = (0, false, false, false);
    for opt in options {
        if common.apply(&opt)? {
            continue;
        }
        let value = opt.value.unwrap_or_default();
        match opt.name {
            'm' => limit = cli::size(&value)?,
            's' => separator = Some(value),
            '2' => two_stage = true,
            'p' => md5 = true,
            'V' => verify = true,
            'U' => fewer_than = Some(2),
            'M' => more_than = Some(cli::number(&value)?),
            'F' => fewer_than = Some(cli::number(&value)?),
            'O' => format = value.to_string_lossy().parse()?,
            'Z' => {
                println!("ua {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            _ => {
                help(common.verbose);
                return Ok(None);
            }
        }
    }
    if two_stage && limit == 0 {
        return Err("the two stage algorithm requires -m".into());
    }
    let count = match (more_than, fewer_than) {
        (more, None) => (more.unwrap_or(1).saturating_add(1), u64::MAX),
        (more, Some(fewer)) => (
            more.map_or(1, |n| n.saturating_add(1)),
            fewer.saturating_sub(1),
        ),
    };
    // Unmatched files were never read in full, so have no hash to show.
    if md5 && count.0 < 2 {
        return Err("-p cannot be used with --unique or --fewer-than".into());
    }

    let config = Config {
        normalise: common.normalise,
        limit: (limit > 0 && !two_stage).then_some(limit),
        by_size: !common.ignore_size,
        sample: if two_stage { limit } else { DEFAULT_SAMPLE },
        md5,
        verify,
    };
    let style = Style {
        format,
        separator: separator
            .unwrap_or_else(|| if common.nul { "\0" } else { " " }.into())
            .as_encoded_bytes()
            .to_vec(),
        terminator: common.terminator(),
    };
    let paths = common.paths(operands)?;
    Ok(Some(Args {
        common,
        config,
        style,
        count,
        paths,
    }))
}

/// Applies `--unique` and friends. A file in no set is a set of one.
fn select(
    sets: Vec<Set>,
    skipped: &[Skipped],
    files: usize,
    (least, most): (u64, u64),
) -> Vec<Set> {
    let wanted = |set: &Set| (least..=most).contains(&(set.members.len() as u64));
    let mut alone = Vec::new();
    if least <= 1 {
        let mut accounted = vec![false; files];
        let members = sets.iter().flat_map(|s| s.members.iter().copied());
        for index in members.chain(skipped.iter().map(|s| s.index)) {
            accounted[index] = true;
        }
        alone.extend((0..files).filter(|&i| !accounted[i]).map(|i| Set {
            members: vec![i],
            digest: None,
        }));
    }
    let mut chosen: Vec<Set> = sets.into_iter().chain(alone).filter(wanted).collect();
    chosen.sort_unstable_by_key(|set| set.members[0]);
    chosen
}

fn run(mut args: Args) -> Result<(), String> {
    args.common.start_threads()?;
    let listing = args.common.list(std::mem::take(&mut args.paths))?;
    let mut report = find_listed(&listing.paths, listing.metas, &args.config);

    if args.common.verbose {
        report.skipped.sort_by_key(|s| s.index);
        for skipped in &report.skipped {
            eprintln!(
                "Skipping {}, {}",
                listing.paths[skipped.index].display(),
                skipped.error
            );
        }
    }

    let sets = select(
        report.sets,
        &report.skipped,
        listing.paths.len(),
        args.count,
    );
    let out = BufWriter::new(io::stdout().lock());
    match output::write(out, &args.style, &listing.paths, &sets) {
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
