//! Hashing file contents.

use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};

use md5::{Digest as _, Md5};

use crate::content::{with_buffers, Content};

/// Which hash function to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Algorithm {
    /// BLAKE3, truncated to 128 bits. Fast and collision resistant; the value
    /// is only used to group files.
    #[default]
    Blake3,
    /// MD5, for output comparable with `md5sum` (`ua -p`).
    Md5,
}

/// A 128-bit hash value. Displays as 32 hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest(pub [u8; 16]);

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Hashes a content stream to its end. Also returns the number of bytes hashed.
pub fn digest<R: Read>(
    content: &mut Content<R>,
    algorithm: Algorithm,
) -> io::Result<(Digest, u64)> {
    with_buffers(|buf, _| {
        let mut length = 0u64;
        let mut feed = |update: &mut dyn FnMut(&[u8])| -> io::Result<()> {
            loop {
                let n = content.next_chunk(buf)?;
                if n == 0 {
                    return Ok(());
                }
                length += n as u64;
                update(&buf[..n]);
            }
        };
        let mut out = [0; 16];
        match algorithm {
            Algorithm::Blake3 => {
                let mut hasher = blake3::Hasher::new();
                feed(&mut |chunk| {
                    hasher.update(chunk);
                })?;
                out.copy_from_slice(&hasher.finalize().as_bytes()[..16]);
            }
            Algorithm::Md5 => {
                let mut hasher = Md5::new();
                feed(&mut |chunk| hasher.update(chunk))?;
                out.copy_from_slice(&hasher.finalize());
            }
        }
        Ok((Digest(out), length))
    })
}

/// Positions `source` so that exactly its last `length` bytes remain.
pub(crate) fn seek_to_tail<S: Seek>(source: &mut S, length: u64) -> io::Result<()> {
    let end = source.seek(SeekFrom::End(0))?;
    source.seek(SeekFrom::Start(end.saturating_sub(length)))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::Normalise;

    #[test]
    fn md5_matches_the_reference_value() {
        let mut content = Content::new(&b"abc"[..], Normalise::default(), None);
        let (value, length) = digest(&mut content, Algorithm::Md5).unwrap();
        assert_eq!(value.to_string(), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(length, 3);
    }
}
