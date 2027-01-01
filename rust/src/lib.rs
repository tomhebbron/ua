//! Finding identical files.
//!
//! The name comes from the Hungarian *ugyanaz*, "the same". This is a Rust
//! rewrite of `ua` and `kua` by Istvan T. Hernadvolgyi (EU.EDGE LLC, 2007),
//! distributed under the same terms: MPL 1.1 or the GPL.
//!
//! The library does all the work and never prints; the two binaries only parse
//! arguments and format results.
//!
//! | module       | responsibility                                          |
//! |--------------|---------------------------------------------------------|
//! | [`walk`]     | listing and examining files, searching directories      |
//! | [`filter`]   | choosing files by size and name                         |
//! | [`output`]   | text, `fdupes`, JSON and CSV formats                    |
//! | [`sys`]      | read-ahead hints to the kernel                          |
//! | [`content`]  | what "the contents of a file" means (`-i`, `-w`, `-m`)  |
//! | [`compare`]  | are two files the same? (early exit, no hashing)        |
//! | [`digest`]   | hashing a file's contents                               |
//! | [`finder`]   | the pipeline that narrows many files down to sets       |
//! | [`cli`]      | option parsing and path input shared by the binaries    |
//!
//! # Example
//!
//! ```no_run
//! use std::path::PathBuf;
//!
//! let paths = vec![PathBuf::from("a"), PathBuf::from("b")];
//! let report = ua::finder::find(&paths, &ua::finder::Config::default());
//! for set in report.sets {
//!     for index in set.members {
//!         println!("{}", paths[index].display());
//!     }
//! }
//! ```

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod cli;
pub mod compare;
pub mod content;
pub mod digest;
pub mod filter;
pub mod finder;
pub mod output;
mod schedule;
pub mod sys;
pub mod walk;
