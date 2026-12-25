//! Where a voice message's samples pass on their way to the sound device.

use crate::{
   Found,
   index::Index,
};

const STRETCH: &str = "playback-audio/src/stretch/mod.rs";
/// The function has this many places to panic at, within this many lines. The
/// others of the file have fewer, or spread over hundreds.
const PLACES: usize = 3;
const LINES: u32 = 40;

/// What reads the next samples of a voice message at the speed it plays at:
///
/// ```text
/// fn(out: &mut Result<usize, Error>, source, samples: &mut [f32])
/// ```
///
/// `out` starts with the byte 0xFF when it is `Ok`, the number of frames 8
/// bytes in, 0 at the end.
pub fn voice_read(ix: &Index<'_>) -> Found<usize> {
   let read = ix.source(STRETCH).filter(|func| {
      let mut lines = func
         .loads()
         .into_iter()
         .filter_map(|at| ix.location_at(at))
         .filter(|location| location.ends_with(ix, STRETCH))
         .map(|location| location.line)
         .collect::<Vec<_>>();
      lines.sort_unstable();
      lines.dedup();
      lines.len() >= PLACES && lines[lines.len() - 1] - lines[0] < LINES
   });
   Ok(read.one("voice message read")?.start)
}
