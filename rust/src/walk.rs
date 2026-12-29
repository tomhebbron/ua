//! Parallel directory traversal (`-r`).
//!
//! The result is what `find <dir> -type f` would list: symbolic links inside a
//! tree are neither followed nor returned, so there are no cycles. A path named
//! by the caller is different: if it is a link to a directory, it is searched.
//!
//! Each directory is read by its own rayon task. Tasks never wait for one
//! another, so stack use does not grow with the depth of the tree.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;

use rayon::prelude::*;
use rayon::Scope;

/// The files found by [`expand`], and what could not be read.
#[derive(Debug, Default)]
pub struct Walk {
    /// Files, in the order of the paths they came from. Those found under one
    /// directory are sorted by path.
    pub files: Vec<PathBuf>,
    /// Directories (or entries) that could not be read.
    pub errors: Vec<(PathBuf, io::Error)>,
}

/// Replaces every directory in `paths` with the regular files beneath it. Other
/// paths are kept as they are, whether or not they exist.
///
/// Runs on the current rayon thread pool.
pub fn expand(paths: Vec<PathBuf>) -> Walk {
    let parts: Vec<Walk> = paths
        .into_par_iter()
        .map(|path| {
            if fs::metadata(&path).is_ok_and(|m| m.is_dir()) {
                tree(path)
            } else {
                Walk {
                    files: vec![path],
                    errors: Vec::new(),
                }
            }
        })
        .collect();

    let mut all = Walk::default();
    for part in parts {
        all.files.extend(part.files);
        all.errors.extend(part.errors);
    }
    all
}

fn tree(root: PathBuf) -> Walk {
    let found = Mutex::new(Walk::default());
    rayon::scope(|scope| directory(scope, root, &found));
    let mut walk = found.into_inner().expect("no task panicked");
    // Tasks finish in any order.
    walk.files.par_sort_unstable();
    walk.errors.sort_by(|a, b| a.0.cmp(&b.0));
    walk
}

/// Reads one directory, spawning a task for each subdirectory.
fn directory<'s>(scope: &Scope<'s>, path: PathBuf, found: &'s Mutex<Walk>) {
    let mut files = Vec::new();
    let mut errors = Vec::new();
    match fs::read_dir(&path) {
        Ok(entries) => {
            for entry in entries {
                // The type usually comes with the entry, saving a `stat`.
                match entry.and_then(|e| Ok((e.file_type()?, e.path()))) {
                    Ok((kind, child)) if kind.is_dir() => {
                        scope.spawn(move |scope| directory(scope, child, found));
                    }
                    Ok((kind, child)) if kind.is_file() => files.push(child),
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
