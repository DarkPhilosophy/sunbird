//! Takes what Discord plays of audio attachments and voice messages, for
//! [`crate::elements::players`] to draw on their players.
//!
//! A voice message is read as Discord's own decoder hands it on, in every
//! build. A file is played by the system: see `gstreamer` and `media_engine`.

#[cfg(target_os = "linux")] mod gstreamer;
#[cfg(windows)] mod media_engine;

use std::{
   collections::BTreeMap,
   ffi::c_void,
   slice,
   sync::{
      Arc,
      Mutex,
      MutexGuard,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_hook::image::Image;
use phoenix_runtime::{
   UiRefusal,
   Visualizer,
   store,
};
use serde::Deserialize;

use crate::visualizer::{
   Source,
   now,
};

/// `fn(out: &mut Result<usize, Error>, source, samples, len)`.
type ReadFn = unsafe extern "C" fn(*mut u8, *mut c_void, *mut f32, usize) -> usize;

/// The first byte of a [`ReadFn`]'s `out` that is `Ok`, and where the number
/// of frames is in it.
const OK: u8 = 0xFF;
const FRAMES: usize = 8;
/// What a voice message is mixed to before it is read.
const CHANNELS: u16 = 2;
const RATE: u32 = 48_000;
/// How many microseconds Discord queues of a voice message, 16384 frames.
const QUEUED: i64 = 341_000;

/// An audio attachment that is open in a player, as those in sight are.
struct File {
   attachment: u64,
   source:     Arc<Source>,
}

static FILES: Mutex<Vec<File>> = Mutex::new(Vec::new());
/// Discord plays one voice message at a time.
pub static VOICE: Source = Source::new();

/// The audio attachments of each message whose players were painted since a
/// file was last opened, None while they are looked up.
static MESSAGES: Mutex<BTreeMap<u64, Option<Vec<u64>>>> = Mutex::new(BTreeMap::new());

static READ: OnceLock<ReadFn> = OnceLock::new();
static LOOK: Mutex<Option<Visualizer>> = Mutex::new(None);
/// Whether `LOOK` holds one, read without its lock as each block passes.
static WANTED: AtomicBool = AtomicBool::new(false);

/// Hooks what plays sounds from [`crate::prepare`], before Discord's threads
/// run.
pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   #[cfg(target_os = "linux")]
   gstreamer::install();
   match crate::located::VOICE_READ.get(ix) {
      Ok(target) => {
         // SAFETY: runs before Discord's threads, and `sigs` found the
         // function, whose signature `ReadFn` spells.
         let original =
            unsafe { crate::hook::<ReadFn>(image, target, read as *const () as usize, "players") };
         if let Some(original) = original {
            let _ = READ.set(original);
         }
      },
      Err(err) => log::warn!("players: {err}, voice messages are not drawn"),
   }
}

/// Reads the next samples of a voice message, and keeps a copy to draw.
unsafe extern "C" fn read(
   out: *mut u8,
   source: *mut c_void,
   samples: *mut f32,
   len: usize,
) -> usize {
   // SAFETY: Discord's own arguments.
   let result = unsafe { READ.wait()(out, source, samples, len) };
   // SAFETY: `out` was just written, `Ok` with a number of frames.
   if wanted()
      && let Some(frames) =
         unsafe { (*out == OK).then(|| out.add(FRAMES).cast::<usize>().read_unaligned()) }
   {
      let filled = frames.saturating_mul(CHANNELS.into()).min(len);
      // SAFETY: the start of Discord's own buffer of `len`, which it filled.
      let samples = unsafe { slice::from_raw_parts(samples, filled) };
      if samples.is_empty() {
         VOICE.end();
      } else {
         let samples = samples.iter().copied();
         VOICE.queue(samples, CHANNELS, RATE, now(), Some(QUEUED));
      }
   }
   result
}

/// Draws what plays as `look` says from its next block on, or stops.
pub fn set(look: Option<Visualizer>) -> Result<(), UiRefusal> {
   if look.is_some()
      && !(crate::elements::supported() && crate::redraw::animates() && READ.get().is_some())
   {
      return Err(UiRefusal::NotFoundInThisBuild);
   }
   if look.is_some() {
      VOICE.arm();
      #[cfg(windows)]
      media_engine::install();
   }
   *LOOK.lock().unwrap_or_else(PoisonError::into_inner) = look;
   WANTED.store(look.is_some(), Ordering::Release);
   crate::mana_theme::request_apply();
   Ok(())
}

pub fn wanted() -> bool {
   WANTED.load(Ordering::Acquire)
}

pub fn look() -> Option<Visualizer> {
   *LOOK.lock().unwrap_or_else(PoisonError::into_inner)
}

fn files() -> MutexGuard<'static, Vec<File>> {
   FILES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether there is anything to draw at `now`.
pub fn sounding(now: i64) -> bool {
   VOICE.moves(now) || files().iter().any(|file| file.source.moves(now))
}

/// The sound of `attachment`, if there is anything of it to draw at `now`.
pub fn file(now: i64, attachment: u64) -> Option<Arc<Source>> {
   let plays = |file: &&File| file.attachment == attachment && file.source.moves(now);
   files()
      .iter()
      .find(plays)
      .map(|file| Arc::clone(&file.source))
}

/// The audio attachments of `message` in the order they show in, None until
/// they are read from Discord's store on a thread of their own.
pub fn attachments(message: u64) -> Option<Vec<u64>> {
   let mut messages = MESSAGES.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(known) = messages.get(&message) {
      return known.clone();
   }
   messages.insert(message, None);
   drop(messages);
   let read = move || {
      let stored = phoenix_runtime::state()
         .and_then(|state| store::message(&state.files_dir(), message))
         .and_then(|stored| serde_json::from_value::<Stored>(stored).ok());
      let mut messages = MESSAGES.lock().unwrap_or_else(PoisonError::into_inner);
      messages.insert(message, Some(stored.map_or_else(Vec::new, Stored::sounds)));
   };
   if let Err(err) = std::thread::Builder::new()
      .name("sunbird-players".into())
      .spawn(read)
   {
      log::warn!("players: no thread to look up a message: {err}");
   }
   None
}

/// A message in Discord's store.
#[derive(Deserialize)]
struct Stored {
   #[serde(default)]
   attachments:       Vec<Attachment>,
   #[serde(default)]
   message_snapshots: Vec<Forwarded>,
}

#[derive(Deserialize)]
struct Forwarded {
   message: Stored,
}

#[derive(Deserialize)]
struct Attachment {
   id:       String,
   #[serde(default)]
   filename: String,
}

impl Stored {
   /// The attachments that have a player for sound, those it forwards too.
   /// Discord goes by how their names end, whatever their type is.
   fn sounds(self) -> Vec<u64> {
      const ENDINGS: [&str; 6] = ["mp3", "m4a", "wav", "ogg", "opus", "flac"];
      let forwarded = self.message_snapshots.into_iter().map(|of| of.message);
      let mut sounds = Vec::new();
      for attachment in self.attachments {
         let ending = attachment
            .filename
            .rsplit_once('.')
            .map(|(_, ending)| ending);
         let sound =
            ending.is_some_and(|ending| ENDINGS.iter().any(|one| ending.eq_ignore_ascii_case(one)));
         sounds.extend(attachment.id.parse::<u64>().ok().filter(|_| sound));
      }
      sounds.extend(forwarded.flat_map(Self::sounds));
      sounds
   }
}

/// Makes room for the sound of `attachment` until it is [`close`]d.
fn open(attachment: u64) -> Arc<Source> {
   let source = Arc::new(Source::new());
   source.arm();
   files().push(File {
      attachment,
      source: Arc::clone(&source),
   });
   // Messages that were not stored in time are looked for again.
   MESSAGES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .clear();
   source
}

fn close(source: &Arc<Source>) {
   files().retain(|file| !Arc::ptr_eq(&file.source, source));
}

/// The attachment an address of Discord's CDN is of:
/// `.../attachments/<channel>/<attachment>/<name>`.
fn attachment(url: &str) -> Option<u64> {
   let (_, path) = url.split_once("attachments/")?;
   path.split('/').nth(1)?.parse().ok()
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn knows_an_attachment_by_its_address() {
      for (url, id) in [
         (
            "https://cdn.discordapp.com/attachments/11/22/a.mp3?ex=1&is=2",
            Some(22),
         ),
         (
            "https://cdn.discordapp.com/ephemeral-attachments/11/22/a.ogg",
            Some(22),
         ),
         ("https://example.com/11/22/a.mp3", None),
         ("https://cdn.discordapp.com/attachments/11", None),
      ] {
         assert_eq!(attachment(url), id, "{url}");
      }
   }

   /// Of an attachment that is open twice, the one that plays is drawn.
   #[test]
   fn draws_the_player_that_plays() {
      let (silent, playing) = (open(1), open(1));
      assert!(file(now(), 1).is_none(), "neither plays");
      let second = std::iter::repeat_n(0.5, 48_000);
      playing.queue(second, 1, RATE, now(), Some(60_000_000));
      playing.end();
      close(&silent);
      assert!(file(now(), 1).is_some_and(|source| Arc::ptr_eq(&source, &playing)));
      assert!(file(now(), 2).is_none(), "another file");
      close(&playing);
      assert!(file(now(), 1).is_none(), "closed");
   }

   #[test]
   fn finds_the_sounds_of_a_message_and_of_what_it_forwards() {
      let stored = r#"{"content": "", "attachments": [
         {"id": "1", "filename": "a.png", "content_type": "image/png"},
         {"id": "2", "filename": "a.b.mp3", "content_type": "application/octet-stream"},
         {"id": "3", "filename": "A.OGG"}, {"id": "4", "filename": "mp3"},
         {"id": "6", "filename": "a.bin", "content_type": "audio/mpeg"}
      ], "message_snapshots": [{"message": {"attachments": [
         {"id": "5", "filename": "b.wav"}
      ]}}]}"#;
      let stored = serde_json::from_str::<Stored>(stored).unwrap();
      assert_eq!(stored.sounds(), [2, 3, 5]);
   }
}
