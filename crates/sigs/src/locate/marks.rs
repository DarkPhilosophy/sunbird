//! How a new message marks its channel: as the last one there, and one of your
//! own as read too.

use std::fmt;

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

impl fmt::Display for Marks {
   fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
      let Self { last, id, read } = self;
      write!(f, "last {last:#x} (message id +{id:#x}), read {read:#x}")
   }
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
   let mut handed_on = Vec::new();
   for callee in calls {
      let Some(func) = ix.function(callee) else {
         continue;
      };
      let steps = flow_ended(func.steps());
      if raises(ix, &steps, id) {
         read.push(callee);
      } else if hands_on(ix, &steps, id) {
         handed_on.push(callee);
      }
      last.extend(
         fields(ix, &steps, message)
            .into_iter()
            .filter(|&(at, field, _)| raises(ix, &steps[at + 1..], field))
            .map(|(.., offset)| (callee, offset)),
      );
   }
   if read.is_empty() {
      read = handed_on;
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
         // x86-64 may look through other registers than it stores through, and
         // in a frame the stack looks like an option too.
         #[cfg(desktop_locators)]
         Op::Store {
            value: Value::Reg(value),
            base,
            offset,
            size: 8,
         } if matches!(ix.isa, crate::index::Isa::X86_64 { .. }) => {
            found |= holds(value) && raised(steps, step, base, offset - 8);
         },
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

/// Whether `steps` hand what `entry` holds as they start to a function that
/// [`raises`] an option to it, as on Android since 360.12.
fn hands_on(ix: &Index<'_>, steps: &[Step], entry: Reg) -> bool {
   let mut found = false;
   flow::follow(ix.isa, steps, entry, |step, holds| {
      let Op::Call(callee) = step.op else {
         return;
      };
      let given = (0..4)
         .filter_map(|index| ix.isa.arg(index))
         .find(|&reg| holds(reg));
      if let (Some(given), Some(func)) = (given, ix.function(callee)) {
         found |= raises(ix, &flow_ended(func.steps()), given);
      }
   });
   found
}

/// Whether `store` and the one of the tag, at `[base + tag]`, are what two
/// branches lead to and past: one there when the option is empty, and right
/// before them one past both when it holds no less.
#[cfg(desktop_locators)]
fn raised(steps: &[Step], store: &Step, base: Reg, tag: isize) -> bool {
   /// How far before the stores the option is found empty.
   const REACH: usize = 6;
   let past = store.at + usize::from(store.len);
   let steps = &steps[..steps.partition_point(|step| step.at < store.at)];
   // What it stores may be loaded again in between.
   let Some(fill) = steps
      .iter()
      .rposition(|step| !matches!(step.op, Op::Load { .. }))
   else {
      return false;
   };
   let tagged = Op::Store {
      value: Value::Imm(1),
      base,
      offset: tag,
      size: 8,
   };
   let leads = |step: &Step, target| matches!(step.op, Op::Branch(to) if to == target);
   let mut before = steps[..fill].iter().rev();
   steps[fill].op == tagged
      && before.next().is_some_and(|step| leads(step, past))
      && before.take(REACH).any(|step| leads(step, steps[fill].at))
}

#[cfg(all(test, desktop_locators))]
mod tests {
   use super::raises;
   use crate::index::{
      Index,
      Isa,
      test_image::{
         BASE,
         macho,
      },
   };

   /// Whether `code` raises an option to what `rcx` holds as it starts.
   fn raises_rcx(code: &[u8]) -> bool {
      let image = macho(code.to_vec(), &[1]);
      let ix = Index::new(&image, Isa::X86_64 { win64: false });
      raises(&ix, &ix.func(BASE).unwrap().steps(), 1)
   }

   #[test]
   fn an_option_is_raised_where_branches_lead_to_and_past_its_stores() {
      let raise = |past: u8| {
         raises_rcx(&[
            0x83, 0x7C, 0x30, 0x20, 1, // cmp dword ptr [rax+rsi+20h], 1
            0x75, 6, // jne, to the stores
            0x48, 0x39, 0x4A, 0x28, // cmp [rdx+28h], rcx
            0x73, past, // jae
            0x48, 0xC7, 0x42, 0x20, 1, 0, 0, 0, // mov qword ptr [rdx+20h], 1
            0x48, 0x89, 0x4A, 0x28, // mov [rdx+28h], rcx
            0x90, 0xC3,
         ])
      };
      assert!(raise(12));
      assert!(!raise(13), "it leads elsewhere");
   }

   #[test]
   fn a_raise_may_load_its_id_again() {
      assert!(raises_rcx(&[
         0x48, 0x89, 0x4D, 0xF8, // mov [rbp-8], rcx
         0x80, 0x7A, 0x20, 0, // cmp byte ptr [rdx+20h], 0
         0x74, 10, // je, to the stores
         0x48, 0x8B, 0x45, 0xF8, // mov rax, [rbp-8]
         0x48, 0x39, 0x42, 0x28, // cmp [rdx+28h], rax
         0x73, 16, // jae, past them
         0x48, 0xC7, 0x42, 0x20, 1, 0, 0, 0, // mov qword ptr [rdx+20h], 1
         0x48, 0x8B, 0x45, 0xF8, // mov rax, [rbp-8]
         0x48, 0x89, 0x42, 0x28, // mov [rdx+28h], rax
         0xC3,
      ]));
   }

   #[test]
   fn an_option_filled_either_way_is_not_raised() {
      assert!(!raises_rcx(&[
         0x83, 0x7A, 0x20, 1, // cmp dword ptr [rdx+20h], 1
         0x48, 0xC7, 0x42, 0x20, 1, 0, 0, 0, // mov qword ptr [rdx+20h], 1
         0x48, 0x89, 0x4A, 0x28, // mov [rdx+28h], rcx
         0xC3,
      ]));
   }
}
