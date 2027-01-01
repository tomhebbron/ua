//! Choosing which files to consider: by size and by name.

use std::path::Path;

use globset::GlobSet;
use regex::bytes::Regex;

/// A file passes if it satisfies every condition that is set.
#[derive(Clone, Debug, Default)]
pub struct Filter {
    /// Smallest size, in bytes.
    pub min: Option<u64>,
    /// Largest size, in bytes.
    pub max: Option<u64>,
    /// The file name must match one of these globs.
    pub names: Option<GlobSet>,
    /// The file name must match this expression.
    pub regex: Option<Regex>,
}

impl Filter {
    /// Whether the name of `path` is acceptable.
    pub fn name_matches(&self, path: &Path) -> bool {
        let Some(name) = path.file_name() else {
            return self.names.is_none() && self.regex.is_none();
        };
        self.names.as_ref().is_none_or(|g| g.is_match(name))
            && self
                .regex
                .as_ref()
                .is_none_or(|r| r.is_match(name.as_encoded_bytes()))
    }

    /// Whether a file of `size` bytes is acceptable.
    pub fn size_matches(&self, size: u64) -> bool {
        self.min.is_none_or(|min| size >= min) && self.max.is_none_or(|max| size <= max)
    }
}
