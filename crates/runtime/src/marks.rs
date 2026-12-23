//! Keeps a message only this device has from marking its channel.
//!
//! `MESSAGE_CREATE`'s handler makes any message its channel's last one, and one
//! of your own the last you read there. The client saves both and names them to
//! Discord later: as it connects, for a forum's unread posts, and when it marks
//! a server read.

use std::{
   ffi::c_void,
   sync::OnceLock,
};

use phoenix_sigs::locate::marks::Marks;

use crate::local::made_up;

type LastFn = unsafe extern "C" fn(*mut c_void, *const c_void);
/// `(state, channel, tag, message)`, the last two an `Option<u64>`.
type ReadFn = unsafe extern "C" fn(*mut c_void, u64, u64, u64);

/// The original, and where a message holds its id.
static LAST: OnceLock<(LastFn, usize)> = OnceLock::new();
static READ: OnceLock<ReadFn> = OnceLock::new();

/// Hooks what `found` holds through `attach`, which points a function at a
/// detour and returns its trampoline, or logs why it could not.
///
/// # Safety
///
/// `found` is of the running 64-bit client, and `attach` returns code that
/// runs its target's original body.
pub unsafe fn install(found: Marks, attach: impl Fn(usize, usize) -> Option<usize>) {
   if let Some(last) = attach(found.last, last_detour as *const () as usize) {
      // SAFETY: the trampoline runs the located function, which has this ABI.
      let last = unsafe { std::mem::transmute::<usize, LastFn>(last) };
      let _ = LAST.set((last, found.id));
   }
   if let Some(read) = attach(found.read, read_detour as *const () as usize) {
      // SAFETY: as above.
      let _ = READ.set(unsafe { std::mem::transmute::<usize, ReadFn>(read) });
   }
   log::info!(
      "channel marks: hooked last @ {:#x} ({}) and read @ {:#x} ({})",
      found.last,
      LAST.get().is_some(),
      found.read,
      READ.get().is_some()
   );
}

/// Whether a message only this device has leaves its channel as it was.
#[must_use]
pub fn kept() -> bool {
   LAST.get().is_some() && READ.get().is_some()
}

unsafe extern "C" fn last_detour(state: *mut c_void, message: *const c_void) {
   let &(last, id) = LAST.wait();
   // SAFETY: `message` is the caller's live message, and `id` where its code
   // reads the id from.
   if !made_up(unsafe { message.byte_add(id).cast::<u64>().read() }) {
      // SAFETY: forwards the function's own arguments.
      unsafe { last(state, message) }
   }
}

unsafe extern "C" fn read_detour(state: *mut c_void, channel: u64, tag: u64, message: u64) {
   if !made_up(message) {
      // SAFETY: forwards the function's own arguments.
      unsafe { READ.wait()(state, channel, tag, message) }
   }
}

#[cfg(test)]
mod tests {
   use std::sync::atomic::{
      AtomicU64,
      Ordering,
   };

   use super::*;

   /// The last id each stand-in for the client's own function was called with.
   static LATEST: AtomicU64 = AtomicU64::new(0);
   static ACKED: AtomicU64 = AtomicU64::new(0);

   #[repr(C)]
   struct Message {
      before: u64,
      id:     u64,
   }

   unsafe extern "C" fn last(_state: *mut c_void, message: *const c_void) {
      // SAFETY: the test passes a live `Message`.
      LATEST.store(
         unsafe { (*message.cast::<Message>()).id },
         Ordering::Relaxed,
      );
   }

   unsafe extern "C" fn read(_state: *mut c_void, _channel: u64, _tag: u64, message: u64) {
      ACKED.store(message, Ordering::Relaxed);
   }

   #[test]
   fn a_message_shown_here_leaves_its_channel_as_it_was() {
      let found = Marks {
         last: last as *const () as usize,
         id:   std::mem::offset_of!(Message, id),
         read: read as *const () as usize,
      };
      // SAFETY: each original is the stand-in itself.
      unsafe { install(found, |target, _| Some(target)) };
      assert!(kept());

      let mark = |id| {
         let message = Message { before: 7, id };
         // SAFETY: the detours get what the stand-ins take.
         unsafe {
            last_detour(std::ptr::null_mut(), (&raw const message).cast());
            read_detour(std::ptr::null_mut(), 1, 1, id);
         }
         (
            LATEST.load(Ordering::Relaxed),
            ACKED.load(Ordering::Relaxed),
         )
      };
      let real = 1_585_254_734_418_149_376;
      assert_eq!(mark(real), (real, real));
      assert_eq!(mark(crate::local::next_id(0)), (real, real));
      assert_eq!(mark(real + 1), (real + 1, real + 1));
   }
}
