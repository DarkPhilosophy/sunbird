//! Samples on their way from the thread that plays or records them to the one
//! that draws them.

use std::{
   sync::{
      LazyLock,
      Mutex,
      OnceLock,
      atomic::{
         AtomicBool,
         AtomicI64,
         AtomicU32,
         Ordering,
      },
   },
   time::Instant,
};

use super::Shown;

/// How many samples are kept, 2.7 seconds of the fastest rate: a player hands
/// them over up to 1.3 seconds before they are heard.
const KEPT: u32 = 1 << 17;
/// The most samples a second kept. A faster file is averaged down, which costs
/// it only what nobody hears. A slower one than the least is no sound.
const FASTEST: u32 = 48_000;
const SLOWEST: u32 = 4_000;
/// Floats may pass full scale a little. What is louder than this, or not a
/// number, is a broken file.
const LOUDEST: f32 = 4.0;
/// How many microseconds without a block are a pause: most come every 10 to 30
/// milliseconds.
const PAUSE: i64 = 150_000;
/// How many microseconds go by at least between two looks at whether the system
/// plays what a player queued.
const LOOK: i64 = 5_000;
/// How many microseconds a system may take to play what it was given.
const WAKES: i64 = 3_000_000;
/// No time [`now`] gives.
const NEVER: i64 = -1;
const UNKNOWN: i64 = i64::MIN;

/// A sound that plays or is recorded, for [`super::draw`] to paint.
///
/// One thread feeds it and the UI thread draws it. Times are microseconds of
/// [`now`], and a sample's index counts every sample since the first.
pub struct Source {
   /// Each sample's bits, at its index modulo [`KEPT`].
   ring:             OnceLock<Box<[AtomicU32]>>,
   /// The index the next sample gets.
   head:             AtomicI64,
   /// The first index that still counts, after a seek.
   floor:            AtomicI64,
   /// How many samples a second are kept.
   rate:             AtomicU32,
   /// When the sample of index 0 was heard, had they all come at this rate, or
   /// [`UNKNOWN`].
   start:            AtomicI64,
   /// When a block of a player was last looked at, and what `start` was then.
   came:             AtomicI64,
   told:             AtomicI64,
   /// When the next block is late enough to be a pause.
   late:             AtomicI64,
   /// What is left plays out, however long the next block takes.
   ended:            AtomicBool,
   /// Since when it is paused, or [`NEVER`].
   paused:           AtomicI64,
   /// Until when the last drawing falls.
   falls:            AtomicI64,
   /// The UI thread's own.
   pub(super) shown: Mutex<Shown>,
}

/// Microseconds on a clock every thread reads.
pub fn now() -> i64 {
   static EPOCH: LazyLock<Instant> = LazyLock::new(Instant::now);
   i64::try_from(EPOCH.elapsed().as_micros()).unwrap_or(i64::MAX)
}

impl Source {
   pub const fn new() -> Self {
      Self {
         ring:   OnceLock::new(),
         head:   AtomicI64::new(0),
         floor:  AtomicI64::new(0),
         rate:   AtomicU32::new(0),
         start:  AtomicI64::new(UNKNOWN),
         came:   AtomicI64::new(0),
         told:   AtomicI64::new(0),
         late:   AtomicI64::new(NEVER),
         ended:  AtomicBool::new(false),
         paused: AtomicI64::new(NEVER),
         falls:  AtomicI64::new(0),
         shown:  Mutex::new(Shown::new()),
      }
   }

   /// Makes room for samples, which are dropped until then. The first drawing
   /// does it too, so that the audio's thread never allocates.
   pub fn arm(&self) -> &[AtomicU32] {
      self
         .ring
         .get_or_init(|| (0..KEPT).map(|_| AtomicU32::new(0)).collect())
   }

   /// Takes the next interleaved samples, heard as they come. Whether they end
   /// a pause. Neither allocates, locks nor logs.
   pub fn push(&self, samples: &[f32], channels: u16, rate: u32) -> bool {
      self.feed(samples.iter().copied(), channels, rate, now(), 0)
   }

   /// Takes the next interleaved samples at the time `now`, the last of which
   /// is heard `ahead` microseconds later. Whether they end a pause.
   fn feed(
      &self,
      samples: impl Iterator<Item = f32>,
      channels: u16,
      rate: u32,
      now: i64,
      ahead: i64,
   ) -> bool {
      let Some((rate, first, head)) = self.write(samples, channels, rate) else {
         return false;
      };
      let mut late = i64::MAX;
      if !self.is_paused() {
         let lasts = |samples: i64| samples * 1_000_000 / i64::from(rate);
         self
            .start
            .store(now + ahead - lasts(head), Ordering::Relaxed);
         self.ended.store(false, Ordering::Relaxed);
         late = now + PAUSE.max(2 * lasts(head - first));
         late = self.late.swap(late, Ordering::Relaxed);
      }
      self.head.store(head, Ordering::Release);
      late <= now
   }

   /// Takes the next samples of a player that queues them, the last of which is
   /// heard `ahead` microseconds after `now` if it knows. Whether the system
   /// plays them, which may take it a second to start: until then the player
   /// fills its queue, and each block is to be heard from another time on.
   pub fn queue(
      &self,
      samples: impl Iterator<Item = f32>,
      channels: u16,
      rate: u32,
      now: i64,
      ahead: Option<i64>,
   ) -> bool {
      let mut plays = self.heard(now).is_some();
      let Some((rate, first, head)) = self.write(samples, channels, rate) else {
         return false;
      };
      if !self.is_paused() {
         let lasts = |samples: i64| samples * 1_000_000 / i64::from(rate);
         let start = ahead.map_or_else(
            || (now - lasts(first)).max(self.start.load(Ordering::Relaxed)),
            |ahead| now + ahead - lasts(head),
         );
         self.start.store(start, Ordering::Relaxed);
         let mut came = self.came.load(Ordering::Relaxed);
         if now - came >= LOOK {
            let told = self.told.swap(start, Ordering::Relaxed);
            plays |= 2 * (start - told).abs() < now - came;
            came = now;
            self.came.store(came, Ordering::Relaxed);
         }
         let late = if plays {
            now + PAUSE.max(2 * lasts(head - first))
         } else {
            came
         };
         self.late.store(late, Ordering::Relaxed);
         self.ended.store(false, Ordering::Relaxed);
      }
      self.head.store(head, Ordering::Release);
      plays
   }

   /// Puts samples behind the last, for their caller to set the head to. The
   /// rate they are kept at, and the head before and after them.
   fn write(
      &self,
      mut samples: impl Iterator<Item = f32>,
      channels: u16,
      rate: u32,
   ) -> Option<(u32, i64, i64)> {
      let ring = self
         .ring
         .get()
         .filter(|_| channels > 0 && rate >= SLOWEST)?;
      let step = rate.div_ceil(FASTEST);
      let rate = rate / step;
      let first = self.head.load(Ordering::Relaxed);
      if self.rate.swap(rate, Ordering::Relaxed) != rate {
         self.floor.store(first, Ordering::Relaxed);
      }
      let group = usize::from(channels) * step as usize;
      let mut head = first;
      loop {
         let (count, sum) = samples
            .by_ref()
            .take(group)
            .fold((0_u16, 0.0), |(count, sum), sample| {
               (count.saturating_add(1), sum + sample)
            });
         if usize::from(count) < group {
            return Some((rate, first, head));
         }
         let sample = sum / f32::from(count);
         let sample = if sample.abs() <= LOUDEST { sample } else { 0.0 };
         if let Some(slot) = slot(ring, head) {
            slot.store(sample.to_bits(), Ordering::Relaxed);
         }
         head += 1;
      }
   }

   /// Forgets what is still to be heard: the player jumped elsewhere.
   pub fn flush(&self) {
      self
         .floor
         .store(self.head.load(Ordering::Relaxed), Ordering::Relaxed);
      self.start.store(UNKNOWN, Ordering::Relaxed);
      self.ended.store(false, Ordering::Relaxed);
   }

   /// What is left plays out: no more samples come, or a player that calls
   /// [`Self::pause`] is only late with them.
   pub fn end(&self) {
      self.ended.store(true, Ordering::Relaxed);
   }

   /// Stops at `now` what is left, until [`Self::resume`] goes on with it, or
   /// starts with what was queued since.
   pub fn pause(&self, now: i64) {
      let _ = self
         .paused
         .compare_exchange(NEVER, now, Ordering::Relaxed, Ordering::Relaxed);
   }

   pub fn resume(&self, now: i64) {
      let since = self.paused.swap(NEVER, Ordering::Relaxed);
      if since == NEVER {
         return;
      }
      if self.start.load(Ordering::Relaxed) != UNKNOWN {
         self.start.fetch_add(now - since, Ordering::Relaxed);
         self.late.fetch_add(now - since, Ordering::Relaxed);
         return;
      }
      let first = self.floor.load(Ordering::Relaxed);
      if self.head.load(Ordering::Acquire) > first {
         let before = first * 1_000_000 / i64::from(self.rate());
         self.start.store(now - before, Ordering::Relaxed);
      }
   }

   fn is_paused(&self) -> bool {
      self.paused.load(Ordering::Relaxed) != NEVER
   }

   /// Whether there is anything to draw, or will be in a moment: it plays,
   /// falls after it did, or waits for the system to start.
   pub fn moves(&self, now: i64) -> bool {
      let came = self.came.load(Ordering::Relaxed);
      let waits = self.late.load(Ordering::Relaxed) == came && now - came < WAKES;
      waits || self.heard(now).is_some() || now < self.falls.load(Ordering::Relaxed)
   }

   pub(super) fn falls_until(&self, time: i64) {
      self.falls.store(time, Ordering::Relaxed);
   }

   pub(super) fn rate(&self) -> u32 {
      self.rate.load(Ordering::Relaxed)
   }

   /// The index of the sample heard at `now`, which is before the first while
   /// that is still to come. None while nothing plays.
   pub(super) fn heard(&self, now: i64) -> Option<i64> {
      let head = self.head.load(Ordering::Acquire);
      let start = self.start.load(Ordering::Relaxed);
      if start == UNKNOWN || self.is_paused() {
         return None;
      }
      let at = (now - start) * i64::from(self.rate()) / 1_000_000;
      let plays = if self.ended.load(Ordering::Relaxed) {
         at < head
      } else {
         now < self.late.load(Ordering::Relaxed)
      };
      plays.then_some(at.min(head))
   }

   /// The `count` samples around index `at`, or the newest where fewer follow
   /// it, as a recording has none. Zero for any it does not have.
   pub(super) fn around(&self, at: i64, count: u32) -> Vec<f32> {
      let ring = self.arm();
      let head = self.head.load(Ordering::Acquire);
      let kept = self
         .floor
         .load(Ordering::Relaxed)
         .max(head - i64::from(KEPT))..head;
      let from = head.min(at + i64::from(count / 2)) - i64::from(count);
      (from..from + i64::from(count))
         .map(|index| {
            let slot = slot(ring, index).filter(|_| kept.contains(&index));
            slot.map_or(0.0, |slot| f32::from_bits(slot.load(Ordering::Relaxed)))
         })
         .collect()
   }
}

/// Where the sample of `index` is kept.
fn slot(ring: &[AtomicU32], index: i64) -> Option<&AtomicU32> {
   ring.get(usize::try_from(index % i64::from(KEPT)).ok()?)
}

#[cfg(test)]
mod tests {
   use super::*;

   const SECOND: i64 = 1_000_000;

   fn armed() -> Source {
      let source = Source::new();
      source.arm();
      source
   }

   /// Every channel and rate comes down to one channel of at most 48 kHz.
   #[test]
   fn mixes_channels_and_averages_fast_rates() {
      for (channels, rate, samples, mixed) in [
         (1, 44_100, &[0.5, -0.5][..], (44_100, &[0.5, -0.5][..])),
         (2, 48_000, &[1.0, 0.0, 0.5, -0.5], (48_000, &[0.5, 0.0])),
         (1, 96_000, &[0.2, 0.4, 0.0, -1.0], (48_000, &[0.3, -0.5])),
         (
            2,
            192_000,
            &[0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0],
            (48_000, &[0.5]),
         ),
         // Half a frame at the end is left out, and so is what is no sound.
         (
            2,
            48_000,
            &[f32::NAN, 0.0, f32::MAX, 0.0, 0.4, 0.2, 0.9],
            (48_000, &[0.0, 0.0, 0.3]),
         ),
      ] {
         let source = armed();
         source.queue(samples.iter().copied(), channels, rate, 0, None);
         let heard = source.around(i64::MAX / 2, u32::try_from(mixed.1.len()).unwrap());
         let same = heard
            .iter()
            .zip(mixed.1)
            .all(|(a, b)| (a - b).abs() < 1.0e-6);
         assert!(
            same && source.rate() == mixed.0,
            "{channels} at {rate}: {heard:?}"
         );
      }
   }

   /// A block handed over early is drawn when it is heard, not when it came.
   #[test]
   fn follows_the_ear_through_seek_and_end() {
      let source = armed();
      let second = |value: f32| std::iter::repeat_n(value, 48_000);
      source.queue(second(0.25), 1, 48_000, 0, Some(SECOND * 3 / 2));
      source.end();
      assert_eq!(
         source.heard(0),
         Some(-24_000),
         "half a second still to wait"
      );
      assert_eq!(source.around(-24_000, 4), [0.0; 4]);
      assert_eq!(source.heard(SECOND), Some(24_000));
      assert_eq!(source.around(0, 4), [0.0, 0.0, 0.25, 0.25]);

      source.flush();
      assert_eq!(source.heard(SECOND), None);
      assert_eq!(
         source.around(24_000, 4),
         [0.0; 4],
         "a seek drops what was queued"
      );
      source.queue(second(-0.5), 1, 48_000, 6 * SECOND, Some(SECOND));
      source.end();
      assert_eq!(source.heard(7 * SECOND - 100_000), Some(48_000 * 2 - 4_800));
      assert_eq!(source.heard(7 * SECOND), None, "over");
   }

   /// What no player tells of is a pause once a block is late.
   #[test]
   fn a_late_block_ends_a_pause() {
      let source = armed();
      let feed = |now, ahead| {
         let second = std::iter::repeat_n(0.5, 48_000);
         source.feed(second, 1, 48_000, now, ahead)
      };
      assert!(feed(0, SECOND), "the first block starts it");
      // Blocks of a second may be two seconds apart.
      assert_eq!(source.heard(2 * SECOND - 1), Some(48_000));
      assert_eq!(source.heard(2 * SECOND), None, "paused");
      assert!(feed(5 * SECOND, SECOND), "goes on");
      assert!(!feed(5 * SECOND, 2 * SECOND));
      assert_eq!(source.heard(5 * SECOND), Some(48_000));
   }

   /// A player that tells of its pauses fills its queue before it plays, and
   /// goes on with what it had queued.
   #[test]
   fn goes_on_where_it_was_paused() {
      let source = armed();
      let queue = |now, ahead| {
         let samples = std::iter::repeat_n(0.5, 24_000);
         source.queue(samples, 1, 48_000, now, ahead)
      };
      source.pause(0);
      assert!(!queue(0, None) && !queue(1, None));
      // It has all of the file, so nothing more tells that it plays.
      source.end();
      assert_eq!(source.heard(1), None, "filled its queue");
      source.resume(SECOND);
      assert_eq!(source.heard(SECOND * 3 / 2), Some(24_000));

      source.pause(SECOND * 3 / 2);
      source.pause(SECOND * 2);
      assert_eq!(source.heard(SECOND * 2), None);
      source.resume(SECOND * 5);
      assert_eq!(source.heard(SECOND * 5), Some(24_000), "where it stopped");
      assert_eq!(source.heard(SECOND * 11 / 2), None, "over");

      source.pause(SECOND * 6);
      source.flush();
      queue(SECOND * 7, None);
      source.end();
      source.resume(SECOND * 8);
      assert_eq!(source.heard(SECOND * 8), Some(48_000), "jumped");
   }

   /// What fills a player's queue is not drawn before the system plays it.
   #[test]
   fn waits_for_a_system_that_wakes_up() {
      const BLOCK: i64 = 20_000;
      let source = armed();
      let queue = |now, ahead| {
         let samples = std::iter::repeat_n(0.5, 960);
         source.queue(samples, 1, 48_000, now, Some(ahead))
      };
      for block in 0..10 {
         assert!(!queue(SECOND + block, 10 * BLOCK));
      }
      assert_eq!(source.heard(SECOND + BLOCK), None);
      assert!(source.moves(2 * SECOND) && !source.moves(5 * SECOND));
      assert!(!queue(2 * SECOND, 10 * BLOCK), "one may only fill it up");
      assert!(!queue(2 * SECOND + LOOK, 10 * BLOCK), "slowly");
      assert!(!queue(3 * SECOND, 10 * BLOCK));
      assert!(queue(3 * SECOND + BLOCK, 10 * BLOCK));
      assert_eq!(source.heard(3 * SECOND + BLOCK), Some(4 * 960));
      assert!(queue(3 * SECOND + BLOCK + 1, 11 * BLOCK), "two at once");
      assert_eq!(source.heard(4 * SECOND), None, "paused");
      assert!(!source.moves(4 * SECOND));
   }

   /// The ring holds the newest samples however many went through it.
   #[test]
   fn keeps_the_newest_samples() {
      let source = armed();
      let kept = i64::from(KEPT);
      let value = |index: i64| f32::from(i16::try_from(index % 1000).unwrap()) / 1000.0;
      for block in 0..400 {
         source.queue(
            (block * 1000..(block + 1) * 1000).map(value),
            1,
            48_000,
            0,
            None,
         );
      }
      let head = 400_000;
      for at in [head - 2, head - kept + 2] {
         let wanted = (at - 2..at + 2).map(value).collect::<Vec<_>>();
         assert_eq!(source.around(at, 4), wanted, "around {at}");
      }
      assert_eq!(source.around(head - kept - 2, 4), [0.0; 4], "written over");
   }
}
