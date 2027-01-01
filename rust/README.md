# ua and kua in Rust

`ua` finds sets of identical files. `kua` finds the files identical to a given
one. This is a rewrite of the C++ tools in the parent directory, with the same
command line and output format.

## Build and install

```bash
cargo install --path .
```

Or `cargo build --release`, which leaves `ua` and `kua` in `target/release/`.
`cargo test` runs the tests and `cargo doc --open` shows the library
documentation. The man pages are in [`man/`](man/).

## Use

```bash
ua -r ~
```

```bash
find ~ -type f -print0 | ua -0 - | tr '\0' '\n'
```

```bash
find /usr/include -name '*.h' | ua -wm256 -2 -s, -
```

```bash
kua -r -f favourite.mpg ~
```

## Performance

Seconds, median, on a 4-core virtual machine with a virtual SSD, over
[yadf](https://github.com/jRimbault/yadf)'s generated test data: mixed sizes
(150,000 files, 27.6 GB) and small files (300,000 files, 1.8 GB).

| program | mixed, cold | mixed, warm | small, cold | small, warm |
|---|--:|--:|--:|--:|
| **ua 2.0.0** | 3.57 | 0.93 | 2.67 | 1.10 |
| yadf 1.5.2, 64 I/O threads | 3.83 | 0.85 | 2.69 | 1.33 |
| yadf 1.5.2 | 4.45 | 0.93 | 3.14 | 1.40 |
| ddh 0.13.0 | 8.68 | 1.97 | 8.55 | 2.36 |
| fddf 1.7.0 | 9.05 | 0.85 | 8.19 | 1.31 |
| dupe-krill 1.5.0 | 17.32 | 4.99 | 21.32 | 4.90 |
| jdupes 1.27.3 | 18.59 | 3.66 | 21.05 | 3.02 |
| fclones 0.35.0 | 23.30 | 4.72 | 26.27 | 7.81 |

`ua` was tuned on this machine with these files, which favours it, and cold
times vary by 20% or more, so treat `ua` and yadf as level from a cold cache.
Spinning disks have not been measured. See [`../bench/`](../bench/) to repeat
the runs.

## Options beyond the original

`-r` and `--depth`; `--min`, `--max`, `--no-empty`, `--name`, `--regex`;
`--skip-links`; `--verify`; `--unique`, `--more-than`, `--fewer-than`;
`--format text|fdupes|json|ndjson|csv`; `-0`; `-j`. See `ua -h` or the man page.

## How it works

The search is a series of filters. Each one splits the groups of candidates
using a more expensive key, and a file left alone in its group is never read
again.

1. **stat**: keep regular files.
2. **size**: files of different lengths differ (skipped with `-w` or `-m`).
3. **head**: hash the first 4 KiB.
4. **tail**: for files over 64 KiB, hash the last 4 KiB.
5. **content**: compare two candidates byte by byte, stopping at the first
   difference; hash larger groups in full.

Each stage reads the files of all groups in parallel, in inode order, and
tells the kernel how each file will be read. Hard links are read once.
Hashing uses BLAKE3, truncated to 128 bits. MD5 is computed only for `-p`, so
that its output still matches `md5sum`.

### Layout

| file              | contents                                            |
|-------------------|-----------------------------------------------------|
| `src/walk.rs`     | listing and examining files                         |
| `src/filter.rs`   | choosing files by size and name                     |
| `src/output.rs`   | output formats                                      |
| `src/schedule.rs` | running reads in order on every thread              |
| `src/sys.rs`      | kernel hints and the open file limit                |
| `src/content.rs`  | what `-i`, `-w` and `-m` mean; the only file reader |
| `src/compare.rs`  | comparing two files                                 |
| `src/digest.rs`   | hashing                                             |
| `src/finder.rs`   | the pipeline above                                  |
| `src/cli.rs`      | option parsing and path input                       |
| `src/bin/`        | the two programs: arguments in, text out            |

The library never prints and uses no `unsafe` code of its own. It does not
memory map files, so a file truncated during a run cannot crash it.

## Differences from the C++ version

Fixed:

* `-i` or `-w` could report a file and a longer file starting with it as
  identical (for example `ua -in`).
* `-m` without `-2` was ignored when exactly two files were candidates.
* A last line of standard input with no newline was dropped.
* A path of 1024 bytes or more on standard input caused an endless loop.
* With `-w` or `-m`, a directory could be reported as identical to an empty
  file.

Changed:

* Sets are printed in the order their first file was given, and files within a
  set keep their input order. Before, the order of sets was arbitrary.
* `-2` no longer changes the speed much, as staged hashing is now automatic.
  It still changes what `-m` means, as before.
* `-b` is accepted and ignored.
* Only regular files are examined, so pipes such as `<(command)` are skipped.
* `kua` stops with an error if the `-f` file cannot be read.
* New: `-r` to search directories, `-0` for NUL terminated names, and `-j` to set the number of threads.

## Licence

As the original: the Mozilla Public License 1.1, or alternatively the GNU GPL.
The original `ua` was written by Istvan T. Hernadvolgyi, EU.EDGE LLC, 2007.
