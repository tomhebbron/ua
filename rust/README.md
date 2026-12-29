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

Measured on a 4-core virtual machine with a virtual SSD, against the C++
version built with `g++ -O3`. "Cold" means the page cache was dropped before
each run (median of 3). "Warm" is the best of several runs after a first one. Cold times vary by about
20% between runs.

| input                                 | cache | C++    | C++ `-2m4096` | Rust   |
|---------------------------------------|-------|--------|---------------|--------|
| `/usr`: 73,279 files, 4.8 GiB         | warm  | 0.90 s | 0.81 s        | 0.15 s |
| 20,000 files of 64 KiB                | warm  | 2.00 s | 0.41 s        | 0.06 s |
| 8 files of 256 MiB                    | warm  | 3.19 s | 3.14 s        | 0.15 s |
| `/usr`                                | cold  | 5.46 s | 5.75 s        | 1.26 s |
| 20,000 files of 64 KiB                | cold  | 5.14 s | 1.84 s        | 0.45 s |
| 8 files of 256 MiB                    | cold  | 3.74 s | 3.69 s        | 0.82 s |
| 2 identical files of 512 MiB          | cold  | 0.69 s | 0.70 s        | 0.72 s |

The table times the search itself, with file names taken from a list. Using
`ua -r` instead of piping from `find` also saves time: on `/usr`, 1.23 s against
1.61 s cold, and 0.17 s against 0.21 s warm (median of 7).

The last row is limited by the disk alone. Results on spinning disks and
network file systems have not been measured; try `-j1` there.

## How it works

The search is a series of filters. Each one splits the groups of candidates
using a more expensive key, and a file left alone in its group is never read
again.

1. **stat**: keep regular files.
2. **size**: files of different lengths differ (skipped with `-w` or `-m`).
3. **head**: hash the first 4 KiB.
4. **tail**: for files over 128 KiB, hash the last 4 KiB.
5. **content**: compare two candidates byte by byte, stopping at the first
   difference; hash larger groups in full.

Each stage reads the files of all groups in parallel. Hard links are read once.
Hashing uses BLAKE3, truncated to 128 bits. MD5 is computed only for `-p`, so
that its output still matches `md5sum`.

### Layout

| file              | contents                                            |
|-------------------|-----------------------------------------------------|
| `src/walk.rs`     | listing the files under directories                 |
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
