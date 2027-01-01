//! `kua` (*keresd ugyanazt*, "find the same"): find files identical to a
//! given one.

use std::io::{self, BufWriter, ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use rayon::prelude::*;

use ua::cli::{self, Common};
use ua::compare::files_equal;
use ua::walk::Meta;

const HELP: &str = "\
kua [OPTION]... -f <file> [FILE]...

where OPTION is
  -f <file>:  file to compare to
  -r:         search directories (symbolic links in them are not followed)
  --depth <n>, --min <size>, --max <size>, --no-empty, --name <glob>,
  --regex <re>, --skip-links: choose files, as for ua
  -i:         ignore case
  -w:         ignore white space
  -n:         do not compare file sizes first
  -v:         verbose output (prints stuff to stderr), verbose help
  -0:         NUL terminated input and output
  -j <n>:     number of threads (default: 32 per CPU, max 128)
  -b <bsize>: accepted for compatibility, has no effect
  -h:         this help (-vh more verbose help)
  -           read file names from stdin
";

const VERBOSE_HELP: &str = "
kua looks for files which are identical to the one given as the argument of -f.

  $ kua -f f.txt *
  $ kua -r -f f.txt ~
";

/// How many candidates are compared before their results are printed, so that
/// matches appear while a long list is still being worked through.
const BATCH: usize = 1024;

struct Args {
    common: Common,
    reference: PathBuf,
    paths: Vec<PathBuf>,
}

fn arguments() -> Result<Option<Args>, String> {
    let spec = format!("{}f:h", Common::SPEC);
    let (options, operands) = cli::parse(std::env::args_os().skip(1), &spec, cli::LONG)?;

    let mut common = Common::default();
    let mut reference = None;
    for opt in options {
        if common.apply(&opt)? {
            continue;
        }
        match opt.name {
            'Z' => {
                println!("kua {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            'f' => reference = opt.value.map(PathBuf::from),
            _ => {
                let more = if common.verbose { VERBOSE_HELP } else { "" };
                print!("{HELP}{more}\nversion: {}\n", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
        }
    }
    let reference = reference.ok_or("-f <file> is required")?;
    let paths = common.paths(operands)?;
    Ok(Some(Args {
        common,
        reference,
        paths,
    }))
}

fn run(args: Args) -> Result<(), String> {
    let Args {
        mut common,
        reference,
        paths,
    } = args;
    common.start_threads()?;
    let listing = common.list(paths)?;

    let fail = |e: io::Error| format!("{}: {e}", reference.display());
    let size = Meta::of(&reference).map_err(fail)?.size;
    std::fs::File::open(&reference).map_err(fail)?;
    // Removing white space changes lengths, so sizes say nothing.
    let by_size = !common.ignore_size && !common.normalise.ignore_space;

    let matches = |(path, meta): (&PathBuf, &io::Result<Meta>)| -> io::Result<bool> {
        let meta = meta
            .as_ref()
            .map_err(|e| io::Error::new(e.kind(), e.to_string()))?;
        if meta.size != size && by_size {
            return Ok(false);
        }
        files_equal(&reference, path, common.normalise, None)
    };

    let mut out = BufWriter::new(io::stdout().lock());
    for (batch, metas) in listing.paths.chunks(BATCH).zip(listing.metas.chunks(BATCH)) {
        let results: Vec<_> = batch
            .par_iter()
            .zip(metas)
            .with_max_len(1)
            .map(matches)
            .collect();
        for (path, result) in batch.iter().zip(results) {
            let written = match result {
                Ok(true) => out
                    .write_all(path.as_os_str().as_encoded_bytes())
                    .and_then(|()| out.write_all(&[common.terminator()])),
                Ok(false) => Ok(()),
                Err(e) => {
                    if common.verbose {
                        eprintln!("Skipping {}, {e}", path.display());
                    }
                    Ok(())
                }
            };
            match written.and_then(|()| out.flush()) {
                Err(e) if e.kind() == ErrorKind::BrokenPipe => return Ok(()),
                other => other.map_err(|e| format!("writing output: {e}"))?,
            }
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    if std::env::args_os().len() <= 1 {
        print!("{HELP}\nversion: {}\n", env!("CARGO_PKG_VERSION"));
        return ExitCode::FAILURE;
    }
    match arguments().and_then(|args| args.map_or(Ok(()), run)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("kua: {message}\nType kua -h for options.");
            ExitCode::FAILURE
        }
    }
}
