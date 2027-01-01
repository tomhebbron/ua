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
use std::io;
use std::path::{Path, PathBuf};

use rayon::prelude::*;

use crate::compare::streams_equal;
use crate::content::{Content, Normalise};
use crate::digest::{digest, seek_to_tail, Algorithm, Digest};
use crate::schedule;
use crate::sys::{self, Access};
use crate::walk::Meta;

/// Default number of bytes hashed by the head and tail stages.
pub const DEFAULT_SAMPLE: u64 = 4096;

/// Files must be this many samples long before the tail is worth a seek.
const TAIL_THRESHOLD: u64 = 16;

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
    /// Compare the members of every set byte by byte before reporting it, so
    /// that the result does not rest on a hash.
    pub verify: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            normalise: Normalise::default(),
            limit: None,
            by_size: true,
            sample: DEFAULT_SAMPLE,
            md5: false,
            verify: false,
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

    /// Where unknown, each input is taken to be a file of its own.
    fn identity(&self, index: usize) -> (u64, u64) {
        self.meta(index)
            .identity
            .unwrap_or((u64::MAX, index as u64))
    }

    /// Splits every selected group by `key`, reading in parallel.
    fn refine<F>(
        &mut self,
        groups: Vec<Group>,
        select: impl Fn(&Group) -> bool,
        key: F,
    ) -> Vec<Group>
    where
        F: Fn(&Path, u64) -> io::Result<Key> + Sync,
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
                let job = *seen.entry(self.identity(index)).or_insert_with(|| {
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
        jobs.sort_unstable_by_key(|job| self.identity(job.links[0]));

        let results = schedule::map(&jobs, |job| {
            let index = job.links[0];
            key(&self.paths[index], self.meta(index).size)
        });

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

        let results = schedule::map(&pairs, |g| self.equal(g.members[0], g.members[1]));

        for (group, result) in pairs.into_iter().zip(results) {
            match result {
                Ok(true) => done.push(group),
                Ok(false) => {}
                Err(skipped) => self.skipped.extend(skipped),
            }
        }
        done
    }

    /// Byte for byte comparison. On failure, says which files are at fault: if
    /// that cannot be told, both.
    fn equal(&self, a: usize, b: usize) -> Result<bool, Vec<Skipped>> {
        let open = |index: usize| sys::open(&self.paths[index], Access::Whole);
        let compare = || -> io::Result<bool> {
            if self.identity(a) == self.identity(b) {
                return open(a).map(|_| true);
            }
            let Config {
                normalise, limit, ..
            } = *self.config;
            streams_equal(
                &mut Content::new(open(a)?, normalise, limit),
                &mut Content::new(open(b)?, normalise, limit),
            )
        };
        compare().map_err(|error| {
            let mut culprits: Vec<usize> =
                [a, b].into_iter().filter(|&i| open(i).is_err()).collect();
            if culprits.is_empty() {
                culprits = vec![a, b];
            }
            culprits
                .into_iter()
                .map(|index| Skipped {
                    index,
                    error: io::Error::new(error.kind(), error.to_string()),
                })
                .collect()
        })
    }

    /// Splits each group into classes of files proven equal by comparison.
    fn verify(&mut self, groups: Vec<Group>) -> Vec<Group> {
        let outcomes: Vec<(Vec<Group>, Vec<Skipped>)> = groups
            .into_par_iter()
            .map(|group| {
                let mut classes = Vec::new();
                let mut skipped = Vec::new();
                let mut rest = group.members;
                while let Some((&first, others)) = rest.split_first() {
                    let mut class = vec![first];
                    let mut different = Vec::new();
                    for &other in others {
                        match self.equal(first, other) {
                            Ok(true) => class.push(other),
                            Ok(false) => different.push(other),
                            Err(failed) => {
                                skipped.extend(failed.into_iter().filter(|s| s.index != first));
                            }
                        }
                    }
                    if class.len() > 1 {
                        classes.push(Group {
                            members: class,
                            proven: true,
                            digest: group.digest,
                        });
                    }
                    rest = different;
                }
                (classes, skipped)
            })
            .collect();
        let mut verified = Vec::new();
        for (classes, skipped) in outcomes {
            verified.extend(classes);
            self.skipped.extend(skipped);
        }
        verified
    }
}

/// Finds the sets of identical files among `paths`.
///
/// Runs on the current rayon thread pool.
pub fn find(paths: &[PathBuf], config: &Config) -> Report {
    let metas = paths.par_iter().map(|path| Meta::of(path)).collect();
    find_listed(paths, metas, config)
}

/// Like [`find`], for files already examined, as by [`crate::walk::list`].
///
/// # Panics
///
/// If `metas` is not as long as `paths`.
pub fn find_listed(paths: &[PathBuf], metas: Vec<io::Result<Meta>>, config: &Config) -> Report {
    assert_eq!(paths.len(), metas.len());
    let normalise = config.normalise;
    let limit = config.limit;
    let by_size = config.by_size && !normalise.ignore_space && limit.is_none();

    let mut finder = Finder {
        paths,
        files: Vec::with_capacity(paths.len()),
        config,
        skipped: Vec::new(),
    };
    let mut sizes: HashMap<u64, Vec<usize>> = HashMap::new();
    for (index, result) in metas.into_iter().enumerate() {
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

    // A pair is cheaper to compare than to hash in full, unless its hash is
    // wanted. It is still sampled first: most pairs that differ do so early,
    // and a comparison would have read far more than a sample to find out.
    let worth_hashing = |g: &Group| config.md5 || g.members.len() > 2;

    // Head stage. Exactly one sample is read: a byte more would cost a second
    // page for every file.
    let sample = config.sample.max(1);
    let head_limit = limit.map_or(sample, |limit| limit.min(sample));
    groups = finder.refine(
        groups,
        |_| true,
        |path, size| {
            let file = sys::open(path, Access::Sample)?;
            let mut content = Content::new(file, normalise, Some(head_limit));
            let (digest, length) = digest(&mut content, Algorithm::Blake3)?;
            // Whether that was all of the content that matters.
            let complete = length < head_limit
                || Some(head_limit) == limit
                || (!normalise.ignore_space && size == length);
            Ok(Key { digest, complete })
        },
    );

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
            |g| sizes[g.members[0]] > large,
            |path, _| {
                let mut file = sys::open(path, Access::Sample)?;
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
    groups = finder.refine(groups, worth_hashing, |path, _| {
        let file = sys::open(path, Access::Whole)?;
        let mut content = Content::new(file, normalise, limit);
        let (digest, _) = digest(&mut content, algorithm)?;
        Ok(Key {
            digest,
            complete: true,
        })
    });
    if config.verify {
        groups = finder.verify(groups);
    }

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
