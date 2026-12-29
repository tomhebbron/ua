//! The *contents* of a file, as far as comparison is concerned.
//!
//! Every comparison and every hash reads files through [`Content`], so the
//! meaning of `-i`, `-w` and `-m` is defined here and nowhere else:
//!
//! 1. ASCII letters are folded to lower case (`-i`),
//! 2. space, tab, CR and LF are removed (`-w`),
//! 3. what remains is cut off after `limit` bytes (`-m`).

use std::cell::RefCell;
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::path::Path;

/// Size of each read buffer. Large enough to keep system call overhead low,
/// small enough to stay in the CPU's L2 cache.
pub const BUFFER_SIZE: usize = 128 * 1024;

/// How raw bytes are turned into comparable bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Normalise {
    /// Treat `A-Z` as `a-z`.
    pub ignore_case: bool,
    /// Drop space, tab, carriage return and line feed.
    pub ignore_space: bool,
}

impl Normalise {
    /// Rewrites `buf` in place and returns the number of bytes kept.
    fn apply(self, buf: &mut [u8]) -> usize {
        if self.ignore_case {
            buf.make_ascii_lowercase();
        }
        if !self.ignore_space {
            return buf.len();
        }
        // Branch-free compaction: always copy, only sometimes advance.
        let mut kept = 0;
        for i in 0..buf.len() {
            let byte = buf[i];
            buf[kept] = byte;
            kept += usize::from(!matches!(byte, b' ' | b'\t' | b'\r' | b'\n'));
        }
        kept
    }
}

/// A stream of normalised bytes.
#[derive(Debug)]
pub struct Content<R> {
    source: R,
    normalise: Normalise,
    remaining: u64,
}

impl Content<File> {
    /// Opens `path`. A `limit` of `None` means the whole file.
    pub fn open(path: &Path, normalise: Normalise, limit: Option<u64>) -> io::Result<Self> {
        Ok(Self::new(File::open(path)?, normalise, limit))
    }
}

impl<R: Read> Content<R> {
    /// Wraps any reader.
    pub fn new(source: R, normalise: Normalise, limit: Option<u64>) -> Self {
        Self {
            source,
            normalise,
            remaining: limit.unwrap_or(u64::MAX),
        }
    }

    /// Fills the front of `buf` with the next piece of content and returns its
    /// length. Zero means the end (of the file, or of the limit). Pieces may be
    /// of any length, so callers must not assume two streams chunk alike.
    pub fn next_chunk(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        debug_assert!(!buf.is_empty());
        while self.remaining > 0 {
            // Without white space removal, never read beyond the limit.
            let want = if self.normalise.ignore_space {
                buf.len()
            } else {
                self.remaining.min(buf.len() as u64) as usize
            };
            let read = match self.source.read(&mut buf[..want]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let kept = self.normalise.apply(&mut buf[..read]) as u64;
            let kept = kept.min(self.remaining);
            if kept > 0 {
                self.remaining -= kept;
                return Ok(kept as usize);
            }
        }
        Ok(0)
    }
}

thread_local! {
    static BUFFERS: RefCell<(Vec<u8>, Vec<u8>)> =
        RefCell::new((vec![0; BUFFER_SIZE], vec![0; BUFFER_SIZE]));
}

/// Lends the calling thread's two read buffers, so that hot loops never
/// allocate. Must not be nested.
pub(crate) fn with_buffers<T>(f: impl FnOnce(&mut [u8], &mut [u8]) -> T) -> T {
    BUFFERS.with(|cell| {
        let (a, b) = &mut *cell.borrow_mut();
        f(a, b)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(data: &[u8], normalise: Normalise, limit: Option<u64>, step: usize) -> Vec<u8> {
        let mut content = Content::new(data, normalise, limit);
        let mut buf = vec![0; step];
        let mut out = Vec::new();
        loop {
            match content.next_chunk(&mut buf).unwrap() {
                0 => return out,
                n => out.extend_from_slice(&buf[..n]),
            }
        }
    }

    #[test]
    fn folds_case_strips_space_then_limits() {
        let both = Normalise {
            ignore_case: true,
            ignore_space: true,
        };
        for step in 1..8 {
            assert_eq!(read_all(b" A b\r\n\tC d ", both, None, step), b"abcd");
            assert_eq!(read_all(b" A b\r\n\tC d ", both, Some(3), step), b"abc");
            assert_eq!(read_all(b"AbC", Normalise::default(), Some(2), step), b"Ab");
            assert_eq!(read_all(b"   \n ", both, None, step), b"");
        }
    }
}
