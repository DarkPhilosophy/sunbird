//! Discord's voice message recorder: what paints its bars, and where the media
//! engine encodes what it records.

use super::paint::float;
use crate::{
   Found,
   index::{
      Func,
      Index,
      Op,
      flow::{
         Val,
         calls,
         follow,
         imm_of,
         walk,
      },
   },
   only,
};

/// The closure that paints the recorder's bars into their canvas:
///
/// ```text
/// fn(self: &{ bars: Vec<(f32, f32)>, color: Hsla }, &Bounds, window, app)
/// ```
///
/// The recorder makes the canvas a call or two down, where the closure's
/// vtable is loaded. It centers the bars, so of the bounds' size it reads only
/// the height.
pub fn bars(ix: &Index<'_>) -> Found<usize> {
   const DEPTH: usize = 2;
   const SIZE: usize = 0x28;
   const LEFT: isize = 0;
   const WIDTH: isize = 8;
   const HEIGHT: isize = 0xC;
   let bounds = ix.isa.arg(1).ok_or("no second argument")?;
   let word = |at: usize| ix.image.read_usize(at);
   let centers = |func: &Func<'_>| {
      let mut read = Vec::new();
      follow(ix.isa, &func.steps(), bounds, |step, holds| {
         if let Some((base, offset, _)) = float(ix, step).and_then(|float| float.read())
            && holds(base)
         {
            read.push(offset);
         }
      });
      read.contains(&LEFT) && read.contains(&HEIGHT) && !read.contains(&WIDTH)
   };
   let mut level = ix
      .source("voice_messages/recorder.rs")
      .iter()
      .map(|func| func.start)
      .collect::<Vec<_>>();
   let mut vtables = Vec::new();
   for _ in 0..=DEPTH {
      let mut next = Vec::new();
      for func in level.iter().filter_map(|&start| ix.function(start)) {
         for step in &func.steps() {
            next.extend(func.callee(step));
            if let Op::Addr { target, .. } = step.op
               && word(target + 8) == Some(SIZE)
               && word(target + 0x10) == Some(8)
            {
               vtables.push(target);
            }
         }
      }
      next.sort_unstable();
      next.dedup();
      level = next;
   }
   vtables.sort_unstable();
   vtables.dedup();
   let found = vtables
      .into_iter()
      .filter_map(|vtable| ix.function(word(vtable + 0x18)?))
      .filter(centers)
      .map(|func| func.start)
      .collect();
   only(found, "the voice message recorder's bars")
}

/// Where the media engine, a library of its own, encodes a recording.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Tap {
   /// `fn(out, encoder, samples: *const f32, count, packet, room)`, which
   /// encodes calls too.
   pub encode: usize,
   /// Its calls from the thread that writes a recording.
   pub sites:  Vec<usize>,
}

/// The calls in the recording's own file that hand over room for the largest
/// packet Opus makes, as their sixth argument.
pub fn tap(ix: &Index<'_>) -> Found<Tap> {
   const ROOM: u64 = 4000;
   const ARG: usize = 5;
   /// Where Windows passes it.
   const SLOT: isize = 0x28;
   let mut found = Vec::new();
   for func in ix.source("media-engine/src/voice_recording.rs") {
      let mut stacked = None;
      walk(ix.isa, &func.steps(), |_, step, regs| {
         if let Op::Store {
            value,
            base,
            offset: SLOT,
            ..
         } = step.op
            && base == ix.isa.sp()
         {
            stacked = imm_of(value, regs);
         }
         if !calls(step) {
            return;
         }
         let room = match ix.isa.arg(ARG) {
            Some(reg) if regs[usize::from(reg)] == Val::Imm(ROOM) => Some(ROOM),
            Some(_) => None,
            None => stacked.take(),
         };
         if room == Some(ROOM)
            && let Some(encode) = func.callee(step)
         {
            found.push((step.at, encode));
         }
      });
   }
   let encode = only(
      found.iter().map(|&(_, encode)| encode).collect(),
      "the voice recording's encoder",
   )?;
   Ok(Tap {
      encode,
      sites: found.into_iter().map(|(site, _)| site).collect(),
   })
}
