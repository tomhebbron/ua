//! Direct comparison of two files.
//!
//! For exactly two candidates this beats hashing: it does the same reading in
//! the worst case, stops at the first difference, and cannot collide.

use std::io::{self, Read};
use std::path::Path;

use crate::content::{with_buffers, Content, Normalise};

/// Reports whether two content streams are byte for byte equal.
pub fn streams_equal<A: Read, B: Read>(a: &mut Content<A>, b: &mut Content<B>) -> io::Result<bool> {
    with_buffers(|buf_a, buf_b| {
        // Unconsumed bytes are buf_x[pos_x..len_x]. The streams may chunk
        // differently (short reads, removed white space).
        let (mut pos_a, mut len_a, mut pos_b, mut len_b) = (0, 0, 0, 0);
        loop {
            if pos_a == len_a {
                (pos_a, len_a) = (0, a.next_chunk(buf_a)?);
            }
            if pos_b == len_b {
                (pos_b, len_b) = (0, b.next_chunk(buf_b)?);
            }
            let n = (len_a - pos_a).min(len_b - pos_b);
            if n == 0 {
                // At least one stream has ended; equal only if both have.
                return Ok(len_a == pos_a && len_b == pos_b);
            }
            if buf_a[pos_a..pos_a + n] != buf_b[pos_b..pos_b + n] {
                return Ok(false);
            }
            pos_a += n;
            pos_b += n;
        }
    })
}

/// Reports whether two files have equal contents. See [`Content`].
pub fn files_equal(
    a: &Path,
    b: &Path,
    normalise: Normalise,
    limit: Option<u64>,
) -> io::Result<bool> {
    let mut a = Content::open(a, normalise, limit)?;
    let mut b = Content::open(b, normalise, limit)?;
    streams_equal(&mut a, &mut b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn equal(a: &[u8], b: &[u8], normalise: Normalise) -> bool {
        streams_equal(
            &mut Content::new(a, normalise, None),
            &mut Content::new(b, normalise, None),
        )
        .unwrap()
    }

    #[test]
    fn a_proper_prefix_is_not_equal() {
        // The C++ version got this wrong under -i and -w.
        let fold = Normalise {
            ignore_case: true,
            ignore_space: false,
        };
        assert!(!equal(b"abc", b"abcdef", fold));
        assert!(!equal(b"abcdef", b"abc", fold));
        assert!(equal(b"ABC", b"abc", fold));
    }

    #[test]
    fn white_space_may_differ_across_buffers() {
        let strip = Normalise {
            ignore_case: false,
            ignore_space: true,
        };
        let mut a = vec![b' '; 3 * crate::content::BUFFER_SIZE];
        a.extend_from_slice(b"xy");
        assert!(equal(&a, b"x y\n", strip));
        assert!(!equal(&a, b"x", strip));
    }
}
