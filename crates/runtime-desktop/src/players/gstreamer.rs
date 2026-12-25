//! Audio attachments on Linux, which `GStreamer` plays.
//!
//! Each is a `playbin`, to which Discord gives a filter that changes the speed.
//! What leaves that filter is read, about a second before it is heard. A player
//! is found when it is told to play or pause, so one that was opened before a
//! plugin wanted it drawn is from the next time on.
//!
//! Which attachment it plays is in its address, or, where Discord loads the
//! file itself, in what it has called for the player's source.

use std::{
   ffi::{
      CStr,
      c_char,
      c_int,
      c_uint,
      c_ulong,
      c_void,
   },
   mem,
   ptr::{
      self,
      NonNull,
      null_mut,
   },
   slice,
   sync::{
      Arc,
      OnceLock,
      atomic::{
         AtomicPtr,
         Ordering,
      },
   },
};

use phoenix_hook::Inline;

use crate::{
   builtins::{
      peek,
      peek_text,
   },
   visualizer::{
      Source,
      now,
   },
};

type Ptr = *mut c_void;
type SetStateFn = unsafe extern "C" fn(Ptr, c_int) -> c_int;
type ConnectFn = unsafe extern "C" fn(Ptr, *const c_char, Ptr, Ptr, Ptr, c_uint) -> c_ulong;
type ProbeFn = unsafe extern "C" fn(Ptr, *mut ProbeInfo, Ptr) -> c_int;

/// `GST_STATE_PAUSED` and `GST_STATE_PLAYING`.
const PAUSED: c_int = 3;
const PLAYING: c_int = 4;
/// `GST_PAD_PROBE_TYPE_BUFFER`, `_EVENT_DOWNSTREAM` and `_EVENT_FLUSH`.
const BUFFER: c_uint = 0x10;
const EVENTS: c_uint = 0x40 | 0x100;
/// `GST_PAD_PROBE_OK`.
const PASS: c_int = 1;
/// `GST_EVENT_FLUSH_STOP`, `GST_EVENT_SEGMENT` and `GST_EVENT_EOS`.
const FLUSHED: c_int = 0x1407;
const SEGMENT: c_int = 0x460E;
const ENDED: c_int = 0x6E0E;
/// `GST_FORMAT_TIME` and `GST_MAP_READ`.
const TIME: c_int = 3;
const MAP_READ: c_uint = 1;
/// Where a `GstEvent` has its type and a `GstBuffer` its time.
const EVENT_TYPE: usize = 64;
const BUFFER_TIME: usize = 72;
/// More nanoseconds than a block is ever late. After a jump the first blocks
/// come before the player has set its clock to the new place, and seem later.
const LATE: i64 = 100_000_000;
/// What a pad that is read keeps its [`Tap`] under.
const TAP: &CStr = c"sunbird-tap";
/// What a player keeps the attachment under that Discord loads for it.
const LOADED: &CStr = c"sunbird-attachment";
/// How many words the closure has that Discord connects, where in what they
/// point to the address may be, and more bytes than it has.
const CAPTURED: usize = 4;
const HELD: usize = 0x60;
const LONGEST: usize = 1 << 12;

/// `GstPadProbeInfo`, as far as it is read.
#[repr(C)]
struct ProbeInfo {
   kind: c_uint,
   id:   c_ulong,
   data: Ptr,
}

/// `GstMapInfo`.
#[repr(C)]
struct Map {
   memory: Ptr,
   flags:  c_uint,
   data:   *const u8,
   size:   usize,
   most:   usize,
   own:    [Ptr; 8],
}

macro_rules! library {
   ($($name:ident($($arg:tt)*) $(-> $out:ty)?;)*) => {
      /// What is called of `GStreamer` and the `GObject` under it.
      struct Library {
         $($name: unsafe extern "C" fn($($arg)*) $(-> $out)?,)*
      }

      impl Library {
         /// None if any is missing.
         ///
         /// # Safety
         /// `lib` is the live handle of `GStreamer`.
         unsafe fn of(lib: Ptr) -> Option<Self> {
            // SAFETY: a live handle and NUL-terminated names, each of the
            // function its headers give this signature.
            unsafe {
               Some(Self {
                  $($name: mem::transmute::<Ptr, Option<unsafe extern "C" fn($($arg)*) $(-> $out)?>>(
                     libc::dlsym(lib, concat!(stringify!($name), "\0").as_ptr().cast()),
                  )?,)*
               })
            }
         }
      }
   };
}

library! {
   g_type_from_name(*const c_char) -> usize;
   g_object_get(Ptr, *const c_char, ...);
   g_object_get_data(Ptr, *const c_char) -> Ptr;
   g_object_set_data(Ptr, *const c_char, Ptr);
   g_free(Ptr);
   gst_object_unref(Ptr);
   gst_mini_object_unref(Ptr);
   gst_element_get_static_pad(Ptr, *const c_char) -> Ptr;
   gst_element_get_clock(Ptr) -> Ptr;
   gst_element_get_base_time(Ptr) -> u64;
   gst_clock_get_time(Ptr) -> u64;
   gst_pad_add_probe(Ptr, c_uint, ProbeFn, Ptr, unsafe extern "C" fn(Ptr)) -> c_ulong;
   gst_pad_get_current_caps(Ptr) -> Ptr;
   gst_pad_get_sticky_event(Ptr, c_int, c_uint) -> Ptr;
   gst_caps_get_structure(Ptr, c_uint) -> Ptr;
   gst_structure_get_int(Ptr, *const c_char, *mut c_int) -> c_int;
   gst_structure_get_string(Ptr, *const c_char) -> *const c_char;
   gst_event_parse_segment(Ptr, *mut Ptr);
   gst_segment_to_running_time(Ptr, c_int, u64) -> u64;
   gst_buffer_map(Ptr, *mut Map, c_uint) -> c_int;
   gst_buffer_unmap(Ptr, *mut Map);
}

static LIBRARY: OnceLock<Library> = OnceLock::new();
static SET_STATE: AtomicPtr<c_void> = AtomicPtr::new(null_mut());
static CONNECT: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

/// One player that is read. Its pad's probe owns it.
struct Tap {
   /// The player, which outlives the pad inside it.
   playbin: Ptr,
   source:  Arc<Source>,
}

impl Drop for Tap {
   fn drop(&mut self) {
      super::close(&self.source);
   }
}

/// Hooks what sets up, starts and stops a player, before Discord's threads run.
pub fn install() {
   // SAFETY: a NUL-terminated name; Discord plays files through the same
   // library, so this only loads it earlier.
   let lib = unsafe { libc::dlopen(c"libgstreamer-1.0.so.0".as_ptr(), libc::RTLD_NOW) };
   if lib.is_null() {
      log::info!("players: no libgstreamer, files are not drawn");
      return;
   }
   // SAFETY: a live handle.
   let Some(library) = (unsafe { Library::of(lib) }) else {
      log::warn!("players: libgstreamer lacks a function, files are not drawn");
      return;
   };
   let _ = LIBRARY.set(library);
   let hooks = [
      (c"g_signal_connect_data", connect as *const (), &CONNECT),
      (c"gst_element_set_state", set_state as *const (), &SET_STATE),
   ];
   for (name, detour, original) in hooks {
      // SAFETY: a live handle and a NUL-terminated name.
      let target = NonNull::new(unsafe { libc::dlsym(lib, name.as_ptr()) });
      let (Some(target), Some(detour)) = (target, NonNull::new(detour.cast_mut().cast())) else {
         log::warn!("players: no {name:?}, files are not drawn");
         return;
      };
      // SAFETY: from `prepare`, before Discord's threads run; the detour has
      // the target's C signature and reads the original from the slot sunhook
      // fills before the jump.
      if let Err(err) = unsafe { Inline::attach_into(target, detour, original) } {
         log::warn!("players: {name:?}: {err}, files are not drawn");
         return;
      }
   }
   log::info!("players: reading files from libgstreamer");
}

/// `g_signal_connect_data`, with which Discord asks for a player's source to
/// fill that from its own loader.
unsafe extern "C" fn connect(
   instance: Ptr,
   signal: *const c_char,
   handler: Ptr,
   data: Ptr,
   destroy: Ptr,
   flags: c_uint,
) -> c_ulong {
   // SAFETY: the caller's live object and NUL-terminated name, and a key that
   // stays.
   unsafe {
      if !signal.is_null()
         && CStr::from_ptr(signal) == c"source-setup"
         && let Some(library) = LIBRARY.get()
         && library.plays(instance)
         && let Some(id) = loaded(data.addr()).and_then(|id| usize::try_from(id).ok())
      {
         let id = ptr::without_provenance_mut(id);
         (library.g_object_set_data)(instance, LOADED.as_ptr(), id);
      }
   }
   // SAFETY: sunhook stores the original before the jump goes in, and the
   // arguments are the caller's own.
   unsafe {
      let original = mem::transmute::<Ptr, ConnectFn>(CONNECT.load(Ordering::Acquire));
      original(instance, signal, handler, data, destroy, flags)
   }
}

/// The attachment whose address is in what the closure at `data` holds: a
/// loader, behind a pointer. Nothing is taken for granted of either.
fn loaded(data: usize) -> Option<u64> {
   let held = peek::<CAPTURED>(data)?;
   held.into_iter().filter(|&word| word != 0).find_map(|word| {
      (0..HELD)
         .step_by(size_of::<usize>())
         .filter_map(|at| peek_text(word.checked_add(at)?, LONGEST))
         .find_map(|text| super::attachment(&text))
   })
}

/// `gst_element_set_state`, which starts and stops every player.
unsafe extern "C" fn set_state(element: Ptr, state: c_int) -> c_int {
   // SAFETY: sunhook stores the original before the jump goes in.
   let original = unsafe { mem::transmute::<Ptr, SetStateFn>(SET_STATE.load(Ordering::Acquire)) };
   // SAFETY: the caller's live element.
   let source = super::wanted()
      .then(|| unsafe { LIBRARY.get()?.tapped(element, state >= PAUSED) })
      .flatten();
   if state != PLAYING
      && let Some(source) = &source
   {
      source.pause(now());
   }
   // SAFETY: the caller's own arguments.
   let changed = unsafe { original(element, state) };
   if let Some(source) = &source {
      if state == PLAYING {
         source.resume(now());
      } else if state < PAUSED {
         source.flush();
      }
   }
   changed
}

impl Library {
   /// Whether `element` is a player.
   ///
   /// # Safety
   /// `element` is null or a live `GObject`.
   unsafe fn plays(&self, element: Ptr) -> bool {
      // SAFETY: an object starts with its class, which starts with its type.
      unsafe {
         let Some(&class) = element.cast::<*const usize>().as_ref() else {
            return false;
         };
         let playbin = (self.g_type_from_name)(c"GstPlayBin".as_ptr());
         !class.is_null() && playbin != 0 && *class == playbin
      }
   }

   /// Where the sound of `element` goes if it plays an attachment, which is
   /// read from now on if it was not and `read` says so.
   ///
   /// # Safety
   /// `element` is null or a live `GstElement`.
   unsafe fn tapped(&self, element: Ptr, read: bool) -> Option<Arc<Source>> {
      // SAFETY: a `playbin` has these properties, a reference and a string
      // that are ours to drop.
      unsafe {
         if !self.plays(element) {
            return None;
         }
         let (mut filter, mut uri) = (null_mut::<c_void>(), null_mut::<c_char>());
         (self.g_object_get)(
            element,
            c"audio-filter".as_ptr(),
            &raw mut filter,
            c"uri".as_ptr(),
            &raw mut uri,
            null_mut::<c_char>(),
         );
         let id = (!uri.is_null())
            .then(|| {
               CStr::from_ptr(uri)
                  .to_str()
                  .ok()
                  .and_then(super::attachment)
            })
            .flatten();
         (self.g_free)(uri.cast());
         let id = id.or_else(|| {
            let id = (self.g_object_get_data)(element, LOADED.as_ptr()).addr() as u64;
            (id != 0).then_some(id)
         });
         if filter.is_null() {
            return None;
         }
         let pad = (self.gst_element_get_static_pad)(filter, c"src".as_ptr());
         (self.gst_object_unref)(filter);
         if pad.is_null() {
            return None;
         }
         let known = (self.g_object_get_data)(pad, TAP.as_ptr())
            .cast::<Tap>()
            .as_ref();
         let source = known.map(|tap| Arc::clone(&tap.source)).or_else(|| {
            let source = super::open(id.filter(|_| read)?);
            let tap = Box::into_raw(Box::new(Tap {
               playbin: element,
               source:  Arc::clone(&source),
            }));
            (self.g_object_set_data)(pad, TAP.as_ptr(), tap.cast());
            (self.gst_pad_add_probe)(pad, BUFFER | EVENTS, passed, tap.cast(), forget);
            Some(source)
         });
         (self.gst_object_unref)(pad);
         source
      }
   }

   /// Hands on what `buffer` holds, which leaves `pad`.
   ///
   /// # Safety
   /// Called by the probe of `tap` on the live `pad`, with a live buffer.
   unsafe fn hand_on(&self, tap: &Tap, pad: Ptr, buffer: Ptr) -> Option<()> {
      // SAFETY: the caller's live objects. The caps and the map are ours to
      // drop, and what they hold is only read before that.
      unsafe {
         let caps = NonNull::new((self.gst_pad_get_current_caps)(pad))?.as_ptr();
         let shape = (self.gst_caps_get_structure)(caps, 0);
         let (mut rate, mut channels) = (0, 0);
         (self.gst_structure_get_int)(shape, c"rate".as_ptr(), &raw mut rate);
         (self.gst_structure_get_int)(shape, c"channels".as_ptr(), &raw mut channels);
         let format = (self.gst_structure_get_string)(shape, c"format".as_ptr());
         let format = (!format.is_null()).then(|| CStr::from_ptr(format).to_bytes().to_vec());
         (self.gst_mini_object_unref)(caps);
         let (rate, channels) = (u32::try_from(rate).ok()?, u16::try_from(channels).ok()?);
         let until = self.until(tap.playbin, pad, buffer);

         let mut map = mem::zeroed::<Map>();
         if (self.gst_buffer_map)(buffer, &raw mut map, MAP_READ) == 0 {
            return None;
         }
         if !map.data.is_null() {
            let bytes = slice::from_raw_parts(map.data, map.size);
            let sound = Sound {
               source: &tap.source,
               channels,
               rate,
               until,
            };
            // The three formats the filter takes.
            match format.as_deref() {
               Some(b"S16LE") => {
                  let samples = bytes
                     .as_chunks()
                     .0
                     .iter()
                     .map(|&two| i16::from_le_bytes(two));
                  sound.hand_on(samples.map(|sample| f32::from(sample) / 32_768.0));
               },
               Some(b"F32LE") => {
                  sound.hand_on(
                     bytes
                        .as_chunks()
                        .0
                        .iter()
                        .map(|&four| f32::from_le_bytes(four)),
                  );
               },
               Some(b"F64LE") => {
                  let samples = bytes
                     .as_chunks()
                     .0
                     .iter()
                     .map(|&eight| f64::from_le_bytes(eight));
                  #[expect(clippy::cast_possible_truncation, reason = "finer than is heard")]
                  sound.hand_on(samples.map(|sample| sample as f32));
               },
               _ => {},
            }
         }
         (self.gst_buffer_unmap)(buffer, &raw mut map);
      }
      Some(())
   }

   /// How many microseconds until `buffer` starts to be heard, once the player
   /// knows.
   ///
   /// # Safety
   /// As for [`Self::hand_on`], with the player of the pad.
   unsafe fn until(&self, playbin: Ptr, pad: Ptr, buffer: Ptr) -> Option<i64> {
      // SAFETY: the caller's live objects, and references that are ours to
      // drop.
      unsafe {
         let clock = NonNull::new((self.gst_element_get_clock)(playbin))?.as_ptr();
         let time = (self.gst_clock_get_time)(clock);
         (self.gst_object_unref)(clock);
         let base = (self.gst_element_get_base_time)(playbin);
         let event = NonNull::new((self.gst_pad_get_sticky_event)(pad, SEGMENT, 0))?.as_ptr();
         let mut segment = null_mut();
         (self.gst_event_parse_segment)(event, &raw mut segment);
         let at = buffer.cast::<u64>().byte_add(BUFFER_TIME).read();
         let at = (self.gst_segment_to_running_time)(segment, TIME, at);
         (self.gst_mini_object_unref)(event);
         let until = i64::try_from(at).ok()? - i64::try_from(time.checked_sub(base)?).ok()?;
         (until > -LATE).then_some(until / 1000)
      }
   }
}

/// The samples of one buffer, on their way to a [`Source`].
struct Sound<'a> {
   source:   &'a Source,
   channels: u16,
   rate:     u32,
   /// How many microseconds until they start to be heard, if that is known.
   until:    Option<i64>,
}

impl Sound<'_> {
   fn hand_on(&self, samples: impl ExactSizeIterator<Item = f32>) {
      let second = u64::from(self.channels) * u64::from(self.rate);
      let lasts = (samples.len() as u64 * 1_000_000)
         .checked_div(second)
         .unwrap_or(0);
      let ahead = self.until.map(|until| until.saturating_add_unsigned(lasts));
      if self
         .source
         .queue(samples, self.channels, self.rate, now(), ahead)
      {
         // A pause is told by `set_state`, so what is queued plays out.
         self.source.end();
      }
   }
}

/// Called as anything leaves a pad that is read.
unsafe extern "C" fn passed(pad: Ptr, info: *mut ProbeInfo, tap: Ptr) -> c_int {
   if super::wanted()
      && let Some(library) = LIBRARY.get()
   {
      // SAFETY: the pad's own tap, and the buffer or event that passes.
      unsafe {
         let (tap, info) = (&*tap.cast::<Tap>(), &*info);
         if info.kind & BUFFER != 0 {
            let _ = library.hand_on(tap, pad, info.data);
         } else {
            match info.data.cast::<c_int>().byte_add(EVENT_TYPE).read() {
               FLUSHED => tap.source.flush(),
               ENDED => tap.source.end(),
               _ => {},
            }
         }
      }
   }
   PASS
}

/// Drops a [`Tap`] with the probe it is of.
unsafe extern "C" fn forget(tap: Ptr) {
   // SAFETY: the box `tapped` gave the probe, which is gone.
   drop(unsafe { Box::from_raw(tap.cast::<Tap>()) });
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn finds_the_address_a_loader_keeps() {
      let loader = |url: &str| {
         (
            [1_usize; 3],
            String::from("video"),
            url.to_owned(),
            [8_usize; 4],
         )
      };
      let found = |url| {
         let loader = loader(url);
         // Unmapped, not a pointer, and the loader.
         let closure = [8, usize::MAX, (&raw const loader).addr(), 0];
         loaded((&raw const closure).addr())
      };
      let url = "https://cdn.discordapp.com/attachments/11/22/a.mp3?ex=1";
      assert_eq!(found(url), Some(22));
      assert_eq!(found("https://example.com/a.mp3"), None);
      assert_eq!(loaded(8), None);
   }
}
