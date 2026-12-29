//! The pipeline that turns a list of files into sets of identical files.
//!
//! It is *partition refinement*. All files start as candidates; each stage
//! splits every group by a more expensive key and drops files left on their
//! own, because a file with no partner needs no further reading.
//!
//! 1. **stat**: keep regular files.
//! 2. **size**: group by length (only when equal content implies equal length,
//!    that is, without `-w` and `-m`).
//! 3. **head**: hash the first few KiB. Most different files differ early.
//! 4. **tail**: for large files, hash the last few KiB, which catches files
//!    that share a header.
//! 5. **content**: two files are compared directly; larger groups are hashed
//!    in full.
//!
//! Within a stage, the files of *all* groups are read in parallel, so one large
//! group and thousands of small ones both keep every thread busy. Hard links to
//! the same inode (and repeated paths) are read once.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use crate::compare::files_equal;
use crate::content::{Content, Normalise};
use crate::digest::{digest, seek_to_tail, Algorithm, Digest};

/// Default number of bytes hashed by the head and tail stages.
pub const DEFAULT_SAMPLE: u64 = 4096;

/// Files must be this many samples long before the tail is worth a seek.
const TAIL_THRESHOLD: u64 = 32;

/// What to look for, and how.
#[derive(Clone, Debug)]
pub struct Config {
    /// Case folding and white space removal.
    pub normalise: Normalise,
    /// Compare only this many bytes of content.
    pub limit: Option<u64>,
    /// Group by file size first. Ignored when sizes cannot be trusted to differ
    /// for different content (white space removal or a limit).
    pub by_size: bool,
    /// Bytes hashed by the head and tail stages.
    pub sample: u64,
    /// Report the MD5 of each set's content in [`Set::digest`].
    pub md5: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            normalise: Normalise::default(),
            limit: None,
            by_size: true,
            sample: DEFAULT_SAMPLE,
            md5: false,
        }
    }
}

/// Two or more files with equal content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Set {
    /// Indices into the input paths, ascending.
    pub members: Vec<usize>,
    /// The MD5 of the content, present when [`Config::md5`] is set.
    pub digest: Option<Digest>,
}

/// A file that could not be examined.
#[derive(Debug)]
pub struct Skipped {
    /// Index into the input paths.
    pub index: usize,
    /// What went wrong.
    pub error: io::Error,
}

/// The result of [`find`].
#[derive(Debug, Default)]
pub struct Report {
    /// The sets of identical files, ordered by their first member.
    pub sets: Vec<Set>,
    /// Unreadable files, in no particular order. They belong to no set.
    pub skipped: Vec<Skipped>,
}

/// Facts about one input file.
#[derive(Clone, Copy, Debug)]
struct Meta {
    size: u64,
    /// Files with equal identity are the same file on disk.
    identity: (u64, u64),
}

fn stat(path: &Path, index: usize) -> io::Result<Meta> {
    let meta = fs::metadata(path)?;
    if !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "Not a file"));
    }
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        let _ = index;
        (meta.dev(), meta.ino())
    };
    #[cfg(not(unix))]
    let identity = (0, index as u64);
    Ok(Meta {
        size: meta.len(),
        identity,
    })
}

/// Candidates that have not yet been told apart.
#[derive(Debug)]
struct Group {
    members: Vec<usize>,
    /// Equality has been established; no further reading is needed.
    proven: bool,
    digest: Option<Digest>,
}

impl Group {
    fn new(members: Vec<usize>) -> Self {
        Self {
            members,
            proven: false,
            digest: None,
        }
    }
}

/// The outcome of one stage for one file.
#[derive(Clone, Copy)]
struct Key {
    digest: Digest,
    /// The digest covered everything that matters about this file.
    complete: bool,
}

struct Finder<'a> {
    paths: &'a [PathBuf],
    /// Parallel to `paths`; `None` for files that could not be examined.
    files: Vec<Option<Meta>>,
    config: &'a Config,
    skipped: Vec<Skipped>,
}

impl Finder<'_> {
    fn meta(&self, index: usize) -> Meta {
        self.files[index].expect("only stat-able files are grouped")
    }

    /// Splits every selected group by `key`, reading in parallel.
    fn refine<F>(
        &mut self,
        groups: Vec<Group>,
        select: impl Fn(&Group) -> bool,
        key: F,
    ) -> Vec<Group>
    where
        F: Fn(&Path) -> io::Result<Key> + Sync,
    {
        let (chosen, mut done): (Vec<_>, Vec<_>) =
            groups.into_iter().partition(|g| !g.proven && select(g));

        // One job per distinct file per group; `links` are its other names.
        struct Job {
            group: usize,
            links: Vec<usize>,
        }
        let mut jobs: Vec<Job> = Vec::new();
        for (group, g) in chosen.iter().enumerate() {
            let mut seen = HashMap::new();
            for &index in &g.members {
                let job = *seen.entry(self.meta(index).identity).or_insert_with(|| {
                    jobs.push(Job {
                        group,
                        links: Vec::new(),
                    });
                    jobs.len() - 1
                });
                jobs[job].links.push(index);
            }
        }
        // Reading in inode order roughly follows disk layout.
        jobs.sort_unstable_by_key(|job| self.meta(job.links[0]).identity);

        let results: Vec<io::Result<Key>> = jobs
            .par_iter()
            .with_max_len(1)
            .map(|job| key(&self.paths[job.links[0]]))
            .collect();

        let mut keyed = Vec::new();
        for (job, result) in jobs.into_iter().zip(results) {
            match result {
                Ok(k) => keyed.extend(
                    job.links
                        .iter()
                        .map(|&i| (job.group, k.digest, i, k.complete)),
                ),
                Err(error) => {
                    let kind = error.kind();
                    let text = error.to_string();
                    self.skipped.extend(job.links.iter().map(|&index| Skipped {
                        index,
                        error: io::Error::new(kind, text.clone()),
                    }));
                }
            }
        }
        keyed.sort_unstable_by_key(|&(group, digest, index, _)| (group, digest, index));

        for run in keyed.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
            if run.len() > 1 {
                done.push(Group {
                    members: run.iter().map(|r| r.2).collect(),
                    proven: run.iter().all(|r| r.3),
                    digest: Some(run[0].1),
                });
            }
        }
        done
    }

    /// Settles every unproven pair by comparing the two files.
    fn compare_pairs(&mut self, groups: Vec<Group>) -> Vec<Group> {
        let (pairs, mut done): (Vec<_>, Vec<_>) = groups
            .into_iter()
            .partition(|g| !g.proven && g.members.len() == 2);

        let results: Vec<_> = pairs
            .par_iter()
            .with_max_len(1)
            .map(|g| {
                let (a, b) = (g.members[0], g.members[1]);
                let (path_a, path_b) = (&self.paths[a], &self.paths[b]);
                let outcome = if self.meta(a).identity == self.meta(b).identity {
                    fs::File::open(path_a).map(|_| true)
                } else {
                    files_equal(path_a, path_b, self.config.normalise, self.config.limit)
                };
                outcome.map_err(|error| {
                    // Say which of the two was at fault.
                    let culprit = if fs::File::open(path_a).is_err() {
                        a
                    } else {
                        b
                    };
                    Skipped {
                        index: culprit,
                        error,
                    }
                })
            })
            .collect();

        for (group, result) in pairs.into_iter().zip(results) {
            match result {
                Ok(true) => done.push(group),
                Ok(false) => {}
                Err(skipped) => self.skipped.push(skipped),
            }
        }
        done
    }
}

/// Finds the sets of identical files among `paths`.
///
/// Runs on the current rayon thread pool.
pub fn find(paths: &[PathBuf], config: &Config) -> Report {
    let normalise = config.normalise;
    let limit = config.limit;
    let by_size = config.by_size && !normalise.ignore_space && limit.is_none();

    let stats: Vec<_> = paths
        .par_iter()
        .enumerate()
        .map(|(index, path)| stat(path, index))
        .collect();

    let mut finder = Finder {
        paths,
        files: Vec::with_capacity(paths.len()),
        config,
        skipped: Vec::new(),
    };
    let mut sizes: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, result) in stats.into_iter().enumerate() {
        match result {
            Ok(meta) => {
                let size = if by_size { meta.size } else { 0 };
                sizes.entry(size).or_default().push(index);
                finder.files.push(Some(meta));
            }
            Err(error) => {
                finder.skipped.push(Skipped { index, error });
                finder.files.push(None);
            }
        }
    }
    let mut groups: Vec<Group> = sizes
        .into_values()
        .filter(|members| members.len() > 1)
        .map(Group::new)
        .collect();

    // A pair is cheaper to compare than to sample, unless its hash is wanted.
    let worth_hashing = |g: &Group| config.md5 || g.members.len() > 2;

    // Head stage. One byte beyond the sample shows whether the file ended.
    let sample = config.sample.max(1);
    let head_limit = match limit {
        Some(limit) if limit <= sample => limit,
        _ => sample.saturating_add(1),
    };
    groups = finder.refine(groups, worth_hashing, |path| {
        let mut content = Content::open(path, normalise, Some(head_limit))?;
        let (digest, length) = digest(&mut content, Algorithm::Blake3)?;
        let complete = length < head_limit || Some(head_limit) == limit;
        Ok(Key { digest, complete })
    });

    // Tail stage. Offsets only line up when content is the raw bytes.
    if by_size {
        let large = sample.saturating_mul(TAIL_THRESHOLD);
        let sizes: Vec<u64> = finder
            .files
            .iter()
            .map(|f| f.map_or(0, |m| m.size))
            .collect();
        groups = finder.refine(
            groups,
            |g| worth_hashing(g) && sizes[g.members[0]] > large,
            |path| {
                let mut file = fs::File::open(path)?;
                seek_to_tail(&mut file, sample)?;
                let mut content = Content::new(file, normalise, None);
                let (digest, _) = digest(&mut content, Algorithm::Blake3)?;
                Ok(Key {
                    digest,
                    complete: false,
                })
            },
        );
    }

    // Content stage.
    if config.md5 {
        // Hash every set, including those already proven, to report its MD5.
        for group in &mut groups {
            group.proven = false;
        }
    } else {
        groups = finder.compare_pairs(groups);
    }
    let algorithm = if config.md5 {
        Algorithm::Md5
    } else {
        Algorithm::Blake3
    };
    groups = finder.refine(groups, worth_hashing, |path| {
        let mut content = Content::open(path, normalise, limit)?;
        let (digest, _) = digest(&mut content, algorithm)?;
        Ok(Key {
            digest,
            complete: true,
        })
    });

    let mut sets: Vec<Set> = groups
        .into_iter()
        .map(|g| Set {
            members: g.members,
            digest: g.digest.filter(|_| config.md5),
        })
        .collect();
    sets.sort_unstable_by_key(|set| set.members[0]);
    Report {
        sets,
        skipped: finder.skipped,
    }
}
