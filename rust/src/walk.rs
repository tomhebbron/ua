//! Turning the paths named by the caller into the list of files to examine,
//! with what the finder needs to know about each.
//!
//! Directories are searched in parallel, and files are `stat`ed by the task
//! that found them, so the finder never has to ask again. The result is what
//! `find <dir> -type f` would list: symbolic links inside a tree are neither
//! followed nor returned, so there are no cycles. A path named by the caller is
//! different: a link is followed.
//!
//! Each directory is read by its own rayon task. Tasks never wait for one
//! another, so stack use does not grow with the depth of the tree.

use std::collections::HashSet;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rayon::prelude::*;
use rayon::Scope;

use crate::filter::Filter;

/// What the finder needs to know about one file.
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    /// Length in bytes.
    pub size: u64,
    /// Files with equal identity are one file on disk. `None` where the
    /// platform cannot tell.
    pub identity: Option<(u64, u64)>,
}

impl Meta {
    /// Rejects anything that is not a regular file.
    pub fn new(metadata: &Metadata) -> io::Result<Self> {
        if !metadata.is_file() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "Not a file"));
        }
        #[cfg(unix)]
        let identity = {
            use std::os::unix::fs::MetadataExt;
            Some((metadata.dev(), metadata.ino()))
        };
        #[cfg(not(unix))]
        let identity = None;
        Ok(Self {
            size: metadata.len(),
            identity,
        })
    }

    /// Follows symbolic links.
    pub fn of(path: &Path) -> io::Result<Self> {
        Self::new(&fs::metadata(path)?)
    }
}

/// What to include.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Search directories. Otherwise they are reported as not being files.
    pub recursive: bool,
    /// How many levels to search: 1 is the files directly in a named directory.
    pub max_depth: Option<usize>,
    /// Applies to named files as well as to those found.
    pub filter: Filter,
    /// List each file once, however many names it has.
    pub skip_links: bool,
}

/// The files to examine: `paths[i]` is described by `metas[i]`.
#[derive(Debug, Default)]
pub struct Listing {
    /// Files in the order of the operands they came from. Those found under one
    /// directory are sorted by path.
    pub paths: Vec<PathBuf>,
    /// `Err` for named paths that cannot be examined.
    pub metas: Vec<io::Result<Meta>>,
    /// Directories, or entries in them, that could not be read.
    pub errors: Vec<(PathBuf, io::Error)>,
}

type Found = Vec<(PathBuf, io::Result<Meta>)>;

#[derive(Default)]
struct Tree {
    files: Found,
    errors: Vec<(PathBuf, io::Error)>,
}

/// Lists and examines the files named by `operands`.
///
/// Runs on the current rayon thread pool.
pub fn list(operands: Vec<PathBuf>, options: &Options) -> Listing {
    let operands = if options.recursive {
        without_overlaps(operands, options.max_depth.is_some())
    } else {
        operands
    };
    let parts: Vec<Tree> = operands
        .into_par_iter()
        .map(|path| {
            let metadata = fs::metadata(&path);
            if options.recursive && metadata.as_ref().is_ok_and(Metadata::is_dir) {
                return tree(path, options);
            }
            let meta = metadata.and_then(|m| Meta::new(&m));
            let wanted = options.filter.name_matches(&path)
                && meta
                    .as_ref()
                    .map_or(true, |m| options.filter.size_matches(m.size));
            Tree {
                files: if wanted {
                    vec![(path, meta)]
                } else {
                    Vec::new()
                },
                errors: Vec::new(),
            }
        })
        .collect();

    let mut listing = Listing::default();
    let mut seen = HashSet::new();
    for part in parts {
        listing.errors.extend(part.errors);
        for (path, meta) in part.files {
            if options.skip_links {
                if let Ok(Some(identity)) = meta.as_ref().map(|m| m.identity) {
                    if !seen.insert(identity) {
                        continue;
                    }
                }
            }
            listing.paths.push(path);
            listing.metas.push(meta);
        }
    }
    listing
}

/// Drops directory operands that would list files a second time: the same
/// directory named twice and, when depth is unlimited, one inside another.
/// Without this, `ua -r . ./photos` would report every photo as a duplicate of
/// itself, which is dangerous if the output is used to delete files.
fn without_overlaps(operands: Vec<PathBuf>, limited: bool) -> Vec<PathBuf> {
    let canonical: Vec<Option<PathBuf>> = operands
        .iter()
        .map(|p| fs::canonicalize(p).ok().filter(|c| c.is_dir()))
        .collect();
    operands
        .into_iter()
        .enumerate()
        .filter(|(i, _)| {
            let Some(dir) = &canonical[*i] else {
                return true;
            };
            !canonical.iter().enumerate().any(|(j, other)| {
                other.as_ref().is_some_and(|other| {
                    if other == dir {
                        j < *i
                    } else {
                        !limited && dir.starts_with(other)
                    }
                })
            })
        })
        .map(|(_, path)| path)
        .collect()
}

fn tree(root: PathBuf, options: &Options) -> Tree {
    let found = Mutex::new(Tree::default());
    rayon::scope(|scope| directory(scope, root, 1, options, &found));
    let mut tree = found.into_inner().expect("no task panicked");
    // Tasks finish in any order.
    tree.files.par_sort_unstable_by(|a, b| a.0.cmp(&b.0));
    tree.errors.sort_by(|a, b| a.0.cmp(&b.0));
    tree
}

/// Reads one directory, spawning a task for each subdirectory.
fn directory<'s>(
    scope: &Scope<'s>,
    path: PathBuf,
    depth: usize,
    options: &'s Options,
    found: &'s Mutex<Tree>,
) {
    if options.max_depth.is_some_and(|max| depth > max) {
        return;
    }
    let mut files = Vec::new();
    let mut errors = Vec::new();
    match fs::read_dir(&path) {
        Ok(entries) => {
            for entry in entries {
                // The type usually comes with the entry, saving a `stat`.
                match entry.and_then(|e| Ok((e.file_type()?, e))) {
                    Ok((kind, entry)) if kind.is_dir() => {
                        let child = entry.path();
                        scope.spawn(move |scope| {
                            directory(scope, child, depth + 1, options, found);
                        });
                    }
                    Ok((kind, entry)) if kind.is_file() => {
                        let child = entry.path();
                        if !options.filter.name_matches(&child) {
                            continue;
                        }
                        // Relative to the open directory, so no path walk.
                        match entry.metadata().and_then(|m| Meta::new(&m)) {
                            Ok(meta) if options.filter.size_matches(meta.size) => {
                                files.push((child, Ok(meta)));
                            }
                            Ok(_) => {}
                            Err(error) => errors.push((child, error)),
                        }
                    }
                    Ok(_) => {}
                    Err(error) => errors.push((path.clone(), error)),
                }
            }
        }
        Err(error) => errors.push((path, error)),
    }
    // Lock once per directory, not once per file.
    let mut found = found.lock().expect("no task panicked");
    found.files.append(&mut files);
    found.errors.append(&mut errors);
}
