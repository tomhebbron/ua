//! End to end tests of both programs, including a check of the pipeline against
//! a brute force oracle.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

const UA: &str = env!("CARGO_BIN_EXE_ua");
const KUA: &str = env!("CARGO_BIN_EXE_kua");

/// A temporary directory, removed on drop.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ua-test-{}-{n}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, data: impl AsRef<[u8]>) -> &Self {
        fs::write(self.0.join(name), data).unwrap();
        self
    }

    fn run(&self, program: &str, args: &[&str], stdin: &str) -> Output {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(&self.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // The program may exit without reading its input.
        let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
        child.wait_with_output().unwrap()
    }

    fn stdout(&self, program: &str, args: &[&str]) -> String {
        let out = self.run(program, args, "");
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn reports_sets_in_input_order() {
    let dir = Dir::new();
    dir.file("a", "one").file("b", "two").file("c", "one");
    dir.file("d", "two").file("e", "three").file("f", "one");
    assert_eq!(
        dir.stdout(UA, &["a", "b", "c", "d", "e", "f"]),
        "a c f\nb d\n"
    );
    assert_eq!(dir.stdout(UA, &["-s,", "a", "c"]), "a,c\n");
}

#[test]
fn prints_md5() {
    let dir = Dir::new();
    dir.file("a", "abc").file("b", "abc");
    assert_eq!(
        dir.stdout(UA, &["-p", "a", "b"]),
        "900150983cd24fb0d6963f7d28e17f72 a b\n"
    );
}

#[test]
fn case_space_and_limit() {
    let dir = Dir::new();
    dir.file("p", "abc").file("q", "abcdef").file("r", "A b\nC");
    assert_eq!(dir.stdout(UA, &["-in", "p", "q"]), "");
    assert_eq!(dir.stdout(UA, &["-iw", "p", "q", "r"]), "p r\n");
    assert_eq!(dir.stdout(UA, &["-m3", "p", "q"]), "p q\n");
    assert_eq!(dir.stdout(UA, &["-2m3", "p", "q"]), "");
}

#[test]
fn skips_what_it_cannot_read() {
    let dir = Dir::new();
    dir.file("a", "").file("b", "");
    fs::create_dir(dir.0.join("d")).unwrap();
    let out = dir.run(UA, &["-vw", "a", "missing", "d", "b"], "");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"a b\n");
    let log = String::from_utf8(out.stderr).unwrap();
    assert!(log.contains("Skipping missing") && log.contains("Skipping d, Not a file"));
}

#[test]
fn reads_names_from_stdin() {
    let dir = Dir::new();
    dir.file("a b", "x").file("c", "x");
    assert_eq!(dir.run(UA, &["-"], "a b\nc").stdout, b"a b c\n");
    assert_eq!(dir.run(UA, &["-0", "-"], "a b\0c\0").stdout, b"a b\0c\0\0");
    assert!(!dir.run(UA, &["-", "c"], "").status.success());
}

#[test]
fn hard_links_and_repeated_paths() {
    let dir = Dir::new();
    dir.file("a", "x");
    fs::hard_link(dir.0.join("a"), dir.0.join("b")).unwrap();
    assert_eq!(dir.stdout(UA, &["a", "b", "a"]), "a b a\n");
}

#[test]
fn usage_errors() {
    let dir = Dir::new();
    for args in [&[][..], &["-2", "a"], &["-b0", "a"], &["-q"], &["-j0", "a"]] {
        assert_eq!(dir.run(UA, args, "").status.code(), Some(1), "{args:?}");
    }
    assert!(dir.run(UA, &["-vh"], "").status.success());
    assert_eq!(dir.run(KUA, &["a"], "").status.code(), Some(1));
    assert_eq!(
        dir.run(KUA, &["-f", "none", "a"], "").status.code(),
        Some(1)
    );
}

#[test]
fn kua_finds_matches() {
    let dir = Dir::new();
    dir.file("ref", "Hello World").file("same", "Hello World");
    dir.file("loose", "helloworld\n")
        .file("other", "Hello Worlds");
    let all = ["-f", "ref", "same", "loose", "other", "missing"];
    assert_eq!(dir.stdout(KUA, &all), "same\n");
    assert_eq!(
        dir.stdout(KUA, &["-iwfref", "same", "loose", "other"]),
        "same\nloose\n"
    );
}

/// Files that differ at the start, middle and end, around the sample and buffer
/// sizes, so that every stage of the pipeline has work to do.
#[test]
fn agrees_with_brute_force() {
    let dir = Dir::new();
    let mut contents: Vec<Vec<u8>> = Vec::new();
    for size in [0usize, 1, 4096, 4097, 5000, 131_072, 131_073, 400_000] {
        let base: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
        for at in [None, Some(0), Some(size / 2), Some(size.wrapping_sub(1))] {
            let mut data = base.clone();
            if let Some(byte) = at.and_then(|at| data.get_mut(at)) {
                *byte = 255;
            }
            // Vary how many copies exist: pairs and larger groups.
            for _ in 0..1 + (size + at.unwrap_or(1)) % 3 {
                contents.push(data.clone());
            }
        }
    }
    let names: Vec<String> = (0..contents.len()).map(|i| format!("f{i:03}")).collect();
    for (name, data) in names.iter().zip(&contents) {
        dir.file(name, data);
    }

    let mut expected = String::new();
    for (i, data) in contents.iter().enumerate() {
        if contents[..i].contains(data) {
            continue;
        }
        let set: Vec<&str> = (i..contents.len())
            .filter(|&j| contents[j] == *data)
            .map(|j| names[j].as_str())
            .collect();
        if set.len() > 1 {
            expected.push_str(&set.join(" "));
            expected.push('\n');
        }
    }

    for flags in [
        &["-j1"][..],
        &["-n"],
        &["-2m1"],
        &["-2m100000"],
        &["-m1000000"],
    ] {
        let args: Vec<&str> = flags
            .iter()
            .copied()
            .chain(names.iter().map(String::as_str))
            .collect();
        assert_eq!(dir.stdout(UA, &args), expected, "{flags:?}");
    }
    // With -p the same sets appear, each behind its hash.
    let args: Vec<&str> = ["-p"]
        .into_iter()
        .chain(names.iter().map(String::as_str))
        .collect();
    let hashed: String = dir
        .stdout(UA, &args)
        .lines()
        .map(|line| format!("{}\n", &line[33..]))
        .collect();
    assert_eq!(hashed, expected);
}

#[test]
fn searches_directories() {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("t/b/c")).unwrap();
    dir.file("t/b/c/deep", "x")
        .file("t/a", "x")
        .file("t/.hidden", "x");
    dir.file("t/b/other", "y").file("top", "x");
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // Neither a loop nor a second name for a file should appear.
        symlink("..", dir.0.join("t/b/loop")).unwrap();
        symlink("a", dir.0.join("t/alias")).unwrap();
        symlink("t", dir.0.join("linked")).unwrap();
        assert_eq!(
            dir.stdout(UA, &["-r", "linked"]),
            "linked/.hidden linked/a linked/b/c/deep\n"
        );
    }
    // Operand order is kept, and each tree is sorted.
    assert_eq!(
        dir.stdout(UA, &["-r", "top", "t"]),
        "top t/.hidden t/a t/b/c/deep\n"
    );
    assert_eq!(
        dir.run(UA, &["-r", "-"], "t\n").stdout,
        b"t/.hidden t/a t/b/c/deep\n"
    );
    assert_eq!(dir.stdout(UA, &["t", "top"]), "");
    assert_eq!(
        dir.stdout(KUA, &["-rf", "top", "t"]),
        "t/.hidden\nt/a\nt/b/c/deep\n"
    );
}

#[test]
fn searches_very_deep_trees() {
    let dir = Dir::new();
    // As deep as the longest path the system accepts allows: 4096 bytes on
    // Linux, 1024 on macOS.
    let levels = if cfg!(target_os = "linux") { 1500 } else { 400 };
    let deep = dir.0.join("d/".repeat(levels));
    fs::create_dir_all(&deep).unwrap();
    fs::write(deep.join("one"), "x").unwrap();
    fs::write(deep.join("two"), "x").unwrap();
    assert_eq!(dir.stdout(UA, &["-r", "d"]).split(' ').count(), 2);
}

#[test]
fn filters_by_size_name_and_depth() {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("t/sub")).unwrap();
    dir.file("t/a.jpg", "12345").file("t/b.jpg", "12345");
    dir.file("t/c.txt", "12345").file("t/sub/d.jpg", "12345");
    dir.file("t/e1", "").file("t/e2", "");
    let run = |args: &[&str]| {
        let mut all = vec!["-r"];
        all.extend_from_slice(args);
        all.push("t");
        dir.stdout(UA, &all)
    };
    assert_eq!(
        run(&["--no-empty"]),
        "t/a.jpg t/b.jpg t/c.txt t/sub/d.jpg\n"
    );
    assert_eq!(run(&["--max", "0"]), "t/e1 t/e2\n");
    assert_eq!(
        run(&["--min=5", "--max=5", "--depth=1"]),
        "t/a.jpg t/b.jpg t/c.txt\n"
    );
    assert_eq!(run(&["--name", "*.jpg"]), "t/a.jpg t/b.jpg t/sub/d.jpg\n");
    assert_eq!(run(&["--regex", "^[bc]\\."]), "t/b.jpg t/c.txt\n");
    assert_eq!(run(&["--depth", "0"]), "");
}

#[test]
fn overlapping_directories_do_not_make_duplicates() {
    let dir = Dir::new();
    fs::create_dir_all(dir.0.join("t/sub")).unwrap();
    dir.file("t/sub/only", "x");
    assert_eq!(dir.stdout(UA, &["-r", "t", "t/sub", "./t", "t/"]), "");
    assert_eq!(dir.stdout(UA, &["-r", "t/sub", "t"]), "");
}

#[test]
fn hard_links_can_be_counted_once() {
    let dir = Dir::new();
    dir.file("a", "x").file("c", "x");
    fs::hard_link(dir.0.join("a"), dir.0.join("b")).unwrap();
    assert_eq!(dir.stdout(UA, &["a", "b", "c"]), "a b c\n");
    assert_eq!(dir.stdout(UA, &["--skip-links", "a", "b", "c"]), "a c\n");
}

#[test]
fn selects_by_number_of_copies() {
    let dir = Dir::new();
    for (name, data) in [
        ("a", "1"),
        ("b", "2"),
        ("c", "2"),
        ("d", "333"),
        ("e", "333"),
        ("f", "333"),
    ] {
        dir.file(name, data);
    }
    let run = |args: &[&str]| {
        let mut all = args.to_vec();
        all.extend_from_slice(&["a", "b", "c", "d", "e", "f", "missing"]);
        dir.stdout(UA, &all)
    };
    assert_eq!(run(&["--unique"]), "a\n");
    assert_eq!(run(&["--more-than", "2"]), "d e f\n");
    assert_eq!(run(&["--fewer-than", "3"]), "a\nb c\n");
    assert_eq!(
        dir.run(UA, &["-p", "--unique", "a"], "").status.code(),
        Some(1)
    );
}

#[test]
fn writes_other_formats() {
    let dir = Dir::new();
    dir.file("a,\"1", "x").file("b", "x");
    let run = |format| dir.stdout(UA, &["--format", format, "a,\"1", "b"]);
    assert_eq!(run("fdupes"), "a,\"1\nb\n\n");
    assert_eq!(run("json"), "[\n {\"files\":[\"a,\\\"1\",\"b\"]}\n]\n");
    assert_eq!(run("ndjson"), "{\"files\":[\"a,\\\"1\",\"b\"]}\n");
    assert_eq!(run("csv"), "set,path\n1,\"a,\"\"1\"\n1,b\n");
    assert_eq!(dir.stdout(UA, &["--format=json"]), "[\n]\n");
    assert_eq!(
        dir.run(UA, &["--format", "xml", "b"], "").status.code(),
        Some(1)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn json_keeps_names_that_are_not_utf8() {
    use std::os::unix::ffi::OsStrExt;
    let dir = Dir::new();
    dir.file("a", "x");
    fs::write(dir.0.join(std::ffi::OsStr::from_bytes(b"\xff")), "x").unwrap();
    assert_eq!(
        dir.stdout(UA, &["-r", "--format", "ndjson", "."]),
        "{\"files\":[\"./a\",{\"bytes\":[46,47,255]}]}\n"
    );
}

/// A small seeded generator, so that failures can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % n
    }
}

/// Random files built from a few pieces, so that equality under `-i`, `-w` and
/// `-m` happens often, compared under random options with the obvious answer.
#[test]
fn random_trees_agree_with_brute_force() {
    let pieces: [&[u8]; 6] = [b"a", b"A", b" ", b"\n", b"b", b"cccccccc"];
    for seed in 1..=40 {
        let mut random = Random(seed);
        let dir = Dir::new();
        let (ignore_case, ignore_space) = (random.below(2) == 1, random.below(2) == 1);
        let limit = [0, 0, 3, 5000][random.below(4) as usize];
        let two_stage = limit > 0 && random.below(2) == 1;
        let verify = random.below(2) == 1;
        let long = [1u64, 1, 700, 20_000][random.below(4) as usize];

        let mut names = Vec::new();
        let mut contents: Vec<Vec<u8>> = Vec::new();
        for i in 0..40 {
            let data = match contents.len() {
                n if n > 0 && random.below(3) == 0 => {
                    contents[random.below(n as u64) as usize].clone()
                }
                _ => {
                    let mut data = vec![b'a'; [0, long][random.below(2) as usize] as usize * 8];
                    for _ in 0..random.below(4) {
                        data.extend_from_slice(pieces[random.below(6) as usize]);
                    }
                    data
                }
            };
            names.push(format!("f{i:02}"));
            dir.file(&names[i], &data);
            contents.push(data);
        }

        let normal: Vec<Vec<u8>> = contents
            .iter()
            .map(|data| {
                let mut out: Vec<u8> = data
                    .iter()
                    .filter(|b| !(ignore_space && b" \t\r\n".contains(b)))
                    .map(|b| {
                        if ignore_case {
                            b.to_ascii_lowercase()
                        } else {
                            *b
                        }
                    })
                    .collect();
                if limit > 0 && !two_stage {
                    out.truncate(limit);
                }
                out
            })
            .collect();
        let mut expected = String::new();
        for (i, data) in normal.iter().enumerate() {
            if normal[..i].contains(data) {
                continue;
            }
            let set: Vec<&str> = (i..normal.len())
                .filter(|&j| normal[j] == *data)
                .map(|j| names[j].as_str())
                .collect();
            if set.len() > 1 {
                expected.push_str(&set.join(" "));
                expected.push('\n');
            }
        }

        let mut args: Vec<String> = Vec::new();
        if ignore_case {
            args.push("-i".into());
        }
        if ignore_space {
            args.push("-w".into());
        }
        if limit > 0 {
            args.push(format!("-m{limit}"));
        }
        if two_stage {
            args.push("-2".into());
        }
        if verify {
            args.push("--verify".into());
        }
        let flags = args.join(" ");
        args.extend(names.iter().cloned());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        assert_eq!(dir.stdout(UA, &args), expected, "seed {seed}: {flags}");
    }
}

/// With few file descriptors and many threads asked for, nothing may go missing.
#[cfg(unix)]
#[test]
fn survives_a_low_open_file_limit() {
    let dir = Dir::new();
    fs::create_dir(dir.0.join("t")).unwrap();
    for i in 0..600 {
        dir.file(&format!("t/{i}"), vec![b'x'; 9000]);
    }
    let script = format!("ulimit -n 40 && exec {UA} -j512 -r --format fdupes t");
    let out = dir.run("sh", &["-c", &script], "");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), 601);
}
