//! Platform hints. All of them are about speed: if one is unsupported or
//! fails, results are unchanged. Only Linux has them here.

use std::fs::File;
use std::io;
use std::path::Path;

/// How a file is about to be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    /// One small read. Read-ahead beyond it would waste disk bandwidth.
    Sample,
    /// Front to back.
    Whole,
}

/// Opens a file for reading without updating its access time where permitted.
pub fn open(path: &Path, access: Access) -> io::Result<File> {
    #[cfg(target_os = "linux")]
    {
        use rustix::fs::{fadvise, Advice, Mode, OFlags};
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOATIME;
        let file = match rustix::fs::open(path, flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            // Only the owner may ask for NOATIME.
            Err(rustix::io::Errno::PERM) => File::open(path)?,
            Err(error) => return Err(error.into()),
        };
        let advice = match access {
            Access::Sample => Advice::Random,
            Access::Whole => Advice::Sequential,
        };
        let _ = fadvise(&file, 0, None, advice);
        Ok(file)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = access;
        File::open(path)
    }
}

/// The most threads that can each hold open files without running into the
/// process's limit. Running out would not be an error worth the name: files
/// that could not be opened would be left out of the result.
pub fn thread_limit() -> usize {
    #[cfg(unix)]
    if let Some(files) = rustix::process::getrlimit(rustix::process::Resource::Nofile).current {
        return threads_for(files);
    }
    usize::MAX
}

/// A comparison holds two files open; allow twice that, and some for the rest.
#[cfg(unix)]
fn threads_for(open_files: u64) -> usize {
    usize::try_from(open_files.saturating_sub(16) / 4)
        .unwrap_or(usize::MAX)
        .max(1)
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn threads_fit_the_open_file_limit() {
        assert_eq!(super::threads_for(256), 60);
        assert_eq!(super::threads_for(1024), 252);
        assert_eq!(super::threads_for(3), 1);
    }
}
