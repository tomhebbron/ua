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
