//! Print jobs as files: what is inside a 3MF, before any printer sees it.
//! Talking to a printer is [`crate::creality`]'s job.
//!
//! - [`paint`] reads and writes one triangle's `paint_color` code.
//! - [`painted`] finds those codes in a 3MF, names the filament behind each
//!   one, and puts them back after an edit.
//!
//! Clean room: written from published notes on the format and from files that
//! slicers saved. No slicer source was read or copied, and none may be: the
//! slicers that share this code are AGPL.

pub mod paint;
pub mod painted;
