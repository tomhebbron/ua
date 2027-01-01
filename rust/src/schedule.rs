//! Running a stage's reads: in list order, on every thread.
//!
//! Rayon's parallel iterators split a list into halves, so threads would start
//! far apart and jump about the disk. Here each thread takes the next item from
//! a shared cursor, which keeps reads in the order the caller chose.
//!
//! `yadf` also runs helper threads that ask the kernel for files shortly before
//! they are needed. That was tried here: with enough reader threads it added
//! nothing measurable, so it was left out.

use std::sync::atomic::{AtomicUsize, Ordering};

/// Applies `work` to every item and returns the results in item order.
pub(crate) fn map<T, R>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    let next = AtomicUsize::new(0);
    let mut results: Vec<(usize, R)> = rayon::broadcast(|_| {
        let mut mine = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            match items.get(at) {
                Some(item) => mine.push((at, work(item))),
                None => return mine,
            }
        }
    })
    .into_iter()
    .flatten()
    .collect();
    results.sort_unstable_by_key(|r| r.0);
    results.into_iter().map(|r| r.1).collect()
}
