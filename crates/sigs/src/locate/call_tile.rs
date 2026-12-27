//! The background of a person's tile in a call, for the `black-call-tiles`
//! tweak.

use crate::{
   Found,
   index::Index,
};

/// The function that picks the background from the person's avatar colour.
///
/// It borrows everything it is given and writes its answer through the return
/// slot: a `u32` of 0 for one colour and 1 for a gradient, then the colour as
/// four `f32`, and the gradient's second.
pub fn background(ix: &Index<'_>) -> Found<usize> {
   // In `discord-desktop-voice/src/voice` up to 2.0.101321.
   Ok(ix
      .source("/tile_color.rs")
      .one("call tile background")?
      .start)
}
