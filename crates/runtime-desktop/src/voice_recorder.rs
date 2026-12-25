//! Draws a voice message in Discord's recorder as it is recorded, in place of
//! Discord's own bars, which stay while no samples come.
//!
//! The samples are the ones Discord encodes, after its noise suppression. The
//! thread that writes a recording hands them to the encoder in calls that
//! [`encode`] stands in for, which reads them and changes nothing.

use std::{
   mem,
   path::Path,
   ptr::with_exposed_provenance_mut,
   slice,
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         AtomicI64,
         Ordering,
      },
   },
   thread,
   time::Duration,
};

use phoenix_hook::image::Image;
use phoenix_runtime::{
   UiRefusal,
   Visualizer,
};
use phoenix_sigs::locate::voice_recorder;

use crate::visualizer::{
   self,
   Place,
   Source,
   now,
};

/// The media engine, a library Discord loads a second or so after its start.
const ENGINE: &str = if cfg!(windows) {
   "discord_media_core.dll"
} else {
   "libdiscord_media_core.so"
};
/// How long between two looks for the engine, and how many there are.
const WAIT: Duration = Duration::from_millis(500);
const TRIES: u32 = 60;
/// How many microseconds after its last paint the recorder is closed.
const CLOSED: i64 = 1_000_000;
/// The samples a second of a recording, and those of each block but the last,
/// 20 milliseconds of one channel.
const RATE: u32 = 48_000;
const BLOCK: usize = 960;

/// What the closure that paints the bars holds.
#[repr(C)]
struct Bars {
   /// The room and the start of the list.
   _list: [usize; 2],
   count: usize,
   /// The theme's hue, saturation, lightness and alpha.
   color: [f32; 4],
}

type PaintFn = unsafe extern "C" fn(*mut Bars, *const [f32; 4], usize, usize);
/// `fn(out, encoder, samples, count, packet, room)`.
type EncodeFn = unsafe extern "C" fn(usize, usize, *const f32, usize, usize, usize) -> usize;

static PAINT: OnceLock<PaintFn> = OnceLock::new();
static ENCODE: OnceLock<EncodeFn> = OnceLock::new();
static LOOK: Mutex<Option<Visualizer>> = Mutex::new(None);
/// Whether `LOOK` holds one, for the thread that writes a recording.
static ON: AtomicBool = AtomicBool::new(false);
static SOURCE: Source = Source::new();
/// When the recorder was last painted.
static PAINTED: AtomicI64 = AtomicI64::new(-CLOSED);

/// Hooks the paint of the recorder's bars, from [`crate::prepare`].
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::RECORDER_BARS.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("voice recorder: {err}");
         return;
      },
   };
   // SAFETY: runs before Discord's threads, and `paint` has the closure's ABI.
   let hooked = unsafe {
      crate::hook::<PaintFn>(
         image,
         found,
         paint as *const () as usize,
         "voice recorder bars",
      )
   };
   if let Some(original) = hooked {
      let _ = PAINT.set(original);
      log::info!("voice recorder: hooked its bars @ {found:#x}");
   }
}

/// Draws what is recorded as `look` says, or leaves it to Discord.
pub fn visualize(look: Option<Visualizer>) -> Result<(), UiRefusal> {
   if look.is_some() {
      if PAINT.get().is_none() || !crate::elements::supported() {
         return Err(UiRefusal::NotFoundInThisBuild);
      }
      tap();
   }
   *LOOK.lock().unwrap_or_else(PoisonError::into_inner) = look;
   ON.store(look.is_some(), Ordering::Release);
   Ok(())
}

/// Taps the media engine, once, on a thread of its own: Discord loads it after
/// the plugins start, and reading a new build of it takes seconds.
fn tap() {
   static TAKEN: AtomicBool = AtomicBool::new(false);
   if TAKEN.swap(true, Ordering::AcqRel) {
      return;
   }
   let seek = || {
      for _ in 0..TRIES {
         if let Some(engine) = engine() {
            hook(&engine);
            return;
         }
         thread::sleep(WAIT);
      }
      // A recorder that opens later has loaded it.
      TAKEN.store(false, Ordering::Release);
   };
   if let Err(err) = thread::Builder::new()
      .name("sunbird-recorder".to_owned())
      .spawn(seek)
   {
      log::warn!("voice recorder: {err}");
   }
}

/// The media engine, once Discord loaded all of it.
fn engine() -> Option<Image<'static>> {
   // SAFETY: Discord keeps its media engine loaded, and what is read of it is
   // code and constants.
   let image = unsafe { Image::loaded() }.into_iter().find(|image| {
      Path::new(&image.path)
         .file_name()
         .is_some_and(|name| name.eq_ignore_ascii_case(ENGINE))
   })?;
   // A library is listed before the pointers in it are filled in. Asking for it
   // again waits until its loading is over.
   #[cfg(target_os = "linux")]
   {
      let path = std::ffi::CString::new(image.path.as_str()).ok()?;
      // SAFETY: `RTLD_NOLOAD` loads nothing, and the handle goes back at once.
      unsafe {
         let handle = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_NOLOAD);
         if handle.is_null() {
            return None;
         }
         libc::dlclose(handle);
      }
   }
   Some(image)
}

/// Puts [`encode`] in the calls that encode a recording, while there is none.
fn hook(engine: &Image<'static>) {
   let Some(state) = phoenix_runtime::state() else {
      return;
   };
   let path = state.home.join("engine-locators.json");
   let tap =
      match crate::located::library(engine, &path, "voice_recorder::tap", voice_recorder::tap) {
         Ok(tap) => tap,
         Err(err) => {
            log::warn!("voice recorder: {err}");
            return;
         },
      };
   // SAFETY: the locator found the function that takes these arguments.
   let _ = ENCODE.set(unsafe { mem::transmute::<usize, EncodeFn>(tap.encode) });
   while now() - PAINTED.load(Ordering::Acquire) < CLOSED {
      thread::sleep(WAIT);
   }
   let detour = encode as *const () as usize;
   let sites = tap.sites.iter().filter(|&&site| {
      // SAFETY: only the thread of a recording runs these calls, and the
      // recorder is closed. `encode` takes the encoder's arguments.
      unsafe { crate::hook_call::<EncodeFn>(engine, site, detour, "voice recording") }.is_some()
   });
   log::info!(
      "voice recorder: tapped {} of {} calls to the encoder",
      sites.count(),
      tap.sites.len()
   );
}

/// Reads a block of a recording on its way to the encoder.
unsafe extern "C" fn encode(
   out: usize,
   encoder: usize,
   samples: *const f32,
   count: usize,
   packet: usize,
   room: usize,
) -> usize {
   if count == BLOCK && ON.load(Ordering::Acquire) {
      // SAFETY: Discord's own call, whose encoder reads these samples next.
      let samples = unsafe { slice::from_raw_parts(samples, count) };
      if SOURCE.push(samples, 1, RATE) {
         // The end of the last recording is not the start of this one.
         SOURCE.flush();
      }
   }
   // SAFETY: Discord's own arguments, for the function it called.
   unsafe { ENCODE.wait()(out, encoder, samples, count, packet, room) }
}

/// Paints the recording in front of the closure that paints Discord's bars.
unsafe extern "C" fn paint(bars: *mut Bars, bounds: *const [f32; 4], window: usize, app: usize) {
   PAINTED.store(now(), Ordering::Release);
   let look = *LOOK.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(look) = look {
      tap();
      // SAFETY: Discord's own call, which its closure and bounds outlive.
      let (bounds, color) = unsafe { (*bounds, (*bars).color) };
      let place = Place::new(bounds, crate::headers::chrome_px(1.0), color);
      // SAFETY: the window that is being painted, on its thread.
      if unsafe { visualizer::draw(window, &SOURCE, look, &place) } {
         // Once it sends, Discord paints the recorder no more, with the last of
         // the sound still up.
         // SAFETY: as above. The closure still frees the list, whose pairs of
         // floats have nothing to drop.
         unsafe {
            (*bars).count = 0;
            crate::modal::request_animation_frame(
               with_exposed_provenance_mut(window),
               with_exposed_provenance_mut(app),
            );
         }
      }
   }
   // SAFETY: Discord's own arguments.
   unsafe { PAINT.wait()(bars, bounds, window, app) };
}
