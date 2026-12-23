//! How a new message marks its channel: as the last one there, and one of your
//! own as read too.

use crate::{
   Found,
   index::{
      Index,
      Op,
      Reg,
      Step,
      Value,
      flow,
      op,
   },
   one,
   registry::flow_ended,
};

/// The functions `MESSAGE_CREATE`'s handler marks a channel with. Each only
/// raises an id the client keeps and later names to Discord.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Marks {
   /// `f(state, message: &Message)`, for the last message there.
   pub last: usize,
   /// Where that `Message` holds its id.
   pub id:   usize,
   /// `f(state, channel: u64, message: Option<u64>)`, for the last one read.
   pub read: usize,
}

/// Locates [`Marks`] among what `handler`, `MESSAGE_CREATE`'s, calls.
pub fn marks(ix: &Index<'_>, handler: usize) -> Found<Marks> {
   let arg = |index| ix.isa.arg(index).ok_or("no argument register");
   let (message, id) = (arg(1)?, arg(3)?);
   let body = match ix.func(handler) {
      Ok(func) => func.steps(),
      // Android lists only what is called directly, so a handler sits in the
      // function before it.
      Err(err) => {
         let end = ix.function(handler).ok_or(err)?.end;
         flow_ended(op::decode(ix.image, ix.isa, handler, end))
      },
   };
   let mut calls = body
      .iter()
      .filter_map(|step| {
         match step.op {
            Op::Call(target) => Some(target),
            _ => None,
         }
      })
      .collect::<Vec<_>>();
   calls.sort_unstable();
   calls.dedup();
   let mut last = Vec::new();
   let mut read = Vec::new();
   for callee in calls {
      let Some(func) = ix.function(callee) else {
         continue;
      };
      let steps = flow_ended(func.steps());
      if raises(ix, &steps, id) {
         read.push(callee);
      }
      last.extend(
         fields(ix, &steps, message)
            .into_iter()
            .filter(|&(at, field, _)| raises(ix, &steps[at + 1..], field))
            .map(|(.., offset)| (callee, offset)),
      );
   }
   let (last, id) = one("channel's last message", &last)?;
   Ok(Marks {
      last,
      id: usize::try_from(id).map_err(|_| "the message id is before the message")?,
      read: one("channel's last message read", &read)?,
   })
}

/// [`marks`] from the gateway registry's `MESSAGE_CREATE` entry.
pub fn marks_of(ix: &Index<'_>) -> Found<Marks> {
   let registry = ix.registry()?;
   let id = registry.id("MESSAGE_CREATE").ok_or("no MESSAGE_CREATE")?;
   marks(ix, registry.entry(id).handler)
}

/// Each word loaded through what `entry` holds on entry: its step, register
/// and offset.
fn fields(ix: &Index<'_>, steps: &[Step], entry: Reg) -> Vec<(usize, Reg, isize)> {
   let mut found = Vec::new();
   let mut at = 0;
   flow::follow(ix.isa, steps, entry, |step, holds| {
      match step.op {
         Op::Load {
            reg,
            base,
            offset,
            size: 8,
         } if holds(base) => found.push((at, reg, offset)),
         Op::LoadPair {
            regs: [first, second],
            base,
            offset,
            size: 8,
         } if holds(base) => found.extend([(at, first, offset), (at, second, offset + 8)]),
         _ => {},
      }
      at += 1;
   });
   found
}

/// Whether `steps` look at an `Option<u64>` and store what `entry` holds as
/// they start in it.
fn raises(ix: &Index<'_>, steps: &[Step], entry: Reg) -> bool {
   let mut found = false;
   let mut seen = Vec::new();
   flow::follow(ix.isa, steps, entry, |step, holds| {
      match step.op {
         Op::Load { base, offset, .. }
         | Op::LoadPair { base, offset, .. }
         | Op::CmpMem { base, offset, .. }
         | Op::TestMem { base, offset, .. } => seen.push((base, offset)),
         Op::Store {
            value: Value::Reg(value),
            base,
            offset,
            size: 8,
         } => found |= holds(value) && seen.contains(&(base, offset - 8)),
         Op::StorePair {
            values: [_, value],
            base,
            offset,
            size: 8,
         } => found |= holds(value) && seen.contains(&(base, offset)),
         _ => {},
      }
   });
   found
}
