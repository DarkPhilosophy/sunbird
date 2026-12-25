//! Draws what plays on its own player: a file's sound grows out of the track of
//! its timeline, a voice message's is how tall the bars are that it has.
//!
//! Discord paints either as quads that follow one another. The line goes in
//! when the first other quad comes, so over the timeline and under its handle.

use std::{
   cell::RefCell,
   sync::Arc,
};

use phoenix_runtime::Visualizer;

use super::{
   FOUND,
   Shape,
   paint::{
      Floats,
      QUAD,
      QUAD_COPY,
      Quad,
   },
   paint_shapes,
   path::Stack,
};
use crate::{
   players::{
      self,
      VOICE,
   },
   redraw,
   visualizer::{
      self,
      FALL,
      Place,
      Source,
      UNDER_LINE,
   },
};

/// How the names of an audio attachment's player, its timeline and a voice
/// message's box end.
const FILE: &[u8] = b"audio_player::AudioPlayer";
const TIMELINE: &[u8] = b"media_player::MediaBar";
const MESSAGE: &[u8] = b"voice-message-cover";
/// The row of a message, which carries its ID.
const ROW: &[u8] = b"msg";

/// In Discord's pixels: how tall the track of a timeline is, how wide and round
/// the bars on it are, how tall the sound gets there and in a voice message,
/// and how far apart bars are in both.
const TRACK: f32 = 6.0;
const BAR: f32 = 3.0;
const ROUND: f32 = 1.0;
const ON_TRACK: f32 = 26.0;
const IN_MESSAGE: f32 = 28.0;
const PITCH: f32 = 6.0;
const WHITE: Floats = [0.0, 0.0, 1.0, 1.0];
/// The opacity a chosen color keeps on what is still to be played.
const TO_COME: f32 = 0.45;
/// The bars of a voice message are more opaque than this only while it plays or
/// is about to.
const PLAYS: f32 = 0.5;
/// For how many microseconds a voice message that starts leaves what is heard
/// to the one before.
const SWITCH: i64 = 200_000;
/// How many voice messages and players of files are remembered.
const MOST: usize = 64;

/// The quads of one player, one after another.
enum Run {
   Track(Track),
   Bars(Bars),
}

/// The timeline of a file. It is painted in layers from the left to where each
/// ends: all of it, what is loaded, what the pointer is over and what was
/// played. Each is its middle, its left end and its right end.
struct Track {
   /// None while it is looked up which files the message has.
   source: Option<Arc<Source>>,
   /// The first layer, once that is complete.
   whole:  Option<Floats>,
   /// As much of the layer now painted as there is.
   layer:  Floats,
   levels: Vec<f32>,
}

/// A voice message, painted in two layers of the same bars. The upper is lower
/// where it is yet to be played, and has none there for the lowest.
struct Bars {
   message: u64,
   /// The color of those still to be played.
   rest:    Floats,
   /// As Discord has them.
   own:     Vec<Floats>,
   /// Whether the next is of the upper layer.
   over:    bool,
   live:    Option<Live>,
}

/// What a voice message shows instead of its own bars.
struct Live {
   levels: Vec<f32>,
   /// Which bars have another over them.
   under:  Vec<bool>,
   /// How much of it shows, from 0 to 1.
   shown:  f32,
   /// How far apart its bars are.
   gap:    f32,
}

/// A voice message as it was painted last.
struct Seen {
   message: u64,
   own:     Vec<Floats>,
   /// How much of its sound showed, from 0 to 1.
   shown:   f32,
   at:      i64,
   /// When it was last painted as one that plays.
   played:  i64,
}

/// The player of one of a message's files.
struct Card {
   message: u64,
   id:      u64,
   top:     f32,
}

thread_local! {
   static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
   static SEEN: RefCell<Vec<Seen>> = const { RefCell::new(Vec::new()) };
   /// The players of messages with more than one, from the top down.
   static CARDS: RefCell<Vec<Card>> = const { RefCell::new(Vec::new()) };
}

/// Takes the next quad: one more of a player, which it may change, or the first
/// after one, which is drawn before it.
///
/// # Safety
/// `x` are the arguments of `paint_quad`.
pub unsafe fn quad(x: &mut [usize; 8]) {
   let run = RUN.take();
   if !players::wanted() {
      return;
   }
   let now = visualizer::now();
   if run.is_none() && !players::sounding(now) {
      return;
   }
   let (Some(found), Some(look)) = (FOUND.get(), players::look()) else {
      return;
   };
   let (window, subject) = (x[0], found.paints.subject[QUAD]);
   if window == 0 || x[subject] == 0 {
      return;
   }
   // SAFETY: `paint_quad`'s `&PaintQuad`, of the shape `paints` read.
   let mut quad = unsafe { Quad::read(x[subject] as *const u8, &found.paints.shape) };
   let run = match run {
      Some(run) if run.goes_on(&quad) => Some(run),
      run => {
         if let Some(run) = run {
            // SAFETY: the window being painted.
            unsafe { run.finish(window, look, now) };
         }
         // SAFETY: as above.
         unsafe { found.stack(window) }.and_then(|stack| Run::start(stack, &quad, now))
      },
   };
   let Some(mut run) = run else {
      return;
   };
   match &mut run {
      // SAFETY: the window being painted.
      Run::Track(track) => unsafe { track.add(window, &quad, look, now) },
      Run::Bars(bars) => {
         if bars.add(&mut quad, look) {
            x[subject] = QUAD_COPY.with(|cell| {
               cell.set(quad.bytes);
               cell.as_ptr() as usize
            });
         }
      },
   }
   RUN.set(Some(run));
}

fn near(one: f32, other: f32) -> bool {
   (one - other).abs() < 0.01
}

/// Whether it may be a bar of a voice message. Where that is silent it is a
/// dot.
fn is_bar([_, _, width, height]: Floats) -> bool {
   width <= BAR * 2.0 && height > width - 0.01
}

const fn middle([_, top, _, height]: Floats) -> f32 {
   height.mul_add(0.5, top)
}

/// Which bar is `left` from the first, where they are `gap` apart.
#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_sign_loss,
   reason = "a number of bars"
)]
fn nth(left: f32, gap: f32) -> usize {
   (left / gap).round() as usize
}

fn same(one: Floats, other: Floats) -> bool {
   one.map(f32::to_bits) == other.map(f32::to_bits)
}

/// `color` as opaque as `part` of it.
fn faded([hue, saturation, lightness, alpha]: Floats, part: f32) -> Floats {
   [hue, saturation, lightness, alpha * part]
}

const fn under_line(look: Visualizer) -> f32 {
   if look.oscilloscope { UNDER_LINE } else { 1.0 }
}

impl Run {
   /// The player `quad` is the first of, if that plays.
   fn start(stack: Stack<'_>, quad: &Quad, now: i64) -> Option<Self> {
      let bounds = quad.get(quad.shape.bounds);
      let [_, top, width, height] = bounds;
      let is_track = height <= TRACK * 2.0 && width > height * 4.0;
      if !(is_track || is_bar(bounds)) || !quad.filled() || quad.bordered() {
         return None;
      }
      let inside = |name| stack.names(0).any(|one| one.ends_with(name));
      if !is_track {
         if !VOICE.moves(now) || !inside(MESSAGE) {
            return None;
         }
         let (message, rest) = (stack.number(ROW)?, quad.get(quad.shape.solid()));
         return Some(Self::Bars(Bars {
            message,
            rest,
            own: Vec::new(),
            over: false,
            live: Live::of(message, rest, now),
         }));
      }
      if !inside(FILE) || !inside(TIMELINE) {
         return None;
      }
      let message = stack.number(ROW)?;
      let source = match players::attachments(message) {
         Some(files) => {
            let nth = if files.len() > 1 {
               place(message, stack.last_number()?, top)
            } else {
               0
            };
            Some(players::file(now, *files.get(nth)?)?)
         },
         None => None,
      };
      Some(Self::Track(Track {
         source,
         whole: None,
         layer: bounds,
         levels: Vec::new(),
      }))
   }

   /// Whether `quad` is one more of it.
   fn goes_on(&self, quad: &Quad) -> bool {
      let bounds = quad.get(quad.shape.bounds);
      match self {
         Self::Track(Track { layer, .. }) => near(bounds[1], layer[1]) && near(bounds[3], layer[3]),
         // Those yet to be played may be less than a dot.
         Self::Bars(Bars { own, .. }) => {
            own.last().is_none_or(|&last| {
               near(bounds[2], last[2]) && (middle(bounds) - middle(last)).abs() < 0.6
            })
         },
      }
   }

   /// Draws what goes over it, and has the next frame drawn while it moves.
   ///
   /// # Safety
   /// `window` is the live window being painted, on its thread.
   unsafe fn finish(self, window: usize, look: Visualizer, now: i64) {
      let (file, bounds, zoom, shown) = match self {
         Self::Track(Track { source: None, .. }) => {
            // SAFETY: the caller's window.
            unsafe { redraw::next_frame(window as *mut _) };
            return;
         },
         Self::Track(track) => {
            let (Some(source), Some(whole)) = (track.source, track.whole) else {
               return;
            };
            if look.spectrograph_color.is_some() && look.spectrograph {
               let color = visualizer::own(look.spectrograph_color, WHITE);
               let (color, played) = (faded(color, under_line(look)), track.layer[2]);
               let mut shapes = grown(whole, &track.levels, |left| left < played, color);
               let to_come = faded(color, TO_COME);
               shapes.extend(grown(whole, &track.levels, |left| left >= played, to_come));
               // SAFETY: the caller's window.
               unsafe { paint_shapes(window, &shapes) };
            }
            let zoom = whole[3] / TRACK;
            let tall = ON_TRACK * zoom;
            (
               Some(source),
               [whole[0], middle(whole) - tall / 2.0, whole[2], tall],
               zoom,
               1.0,
            )
         },
         Self::Bars(Bars {
            message,
            rest,
            own,
            live,
            ..
         }) => {
            let first = own[0];
            let right = own
               .iter()
               .fold(0.0, |right: f32, bar| right.max(bar[0] + bar[2]));
            let plays = rest[3] > PLAYS;
            let live = live.map(|live| (live.gap / PITCH, live.shown));
            see(
               message,
               own,
               live.map_or(0.0, |(_, shown)| shown),
               plays,
               now,
            );
            let Some((zoom, shown)) = live else {
               if plays && VOICE.moves(now) {
                  // SAFETY: the caller's window.
                  unsafe { redraw::next_frame(window as *mut _) };
               }
               return;
            };
            let tall = IN_MESSAGE * zoom;
            let width = right - first[0];
            (
               None,
               [first[0], middle(first) - tall / 2.0, width, tall],
               zoom,
               shown,
            )
         },
      };
      let source = file.as_deref().unwrap_or(&VOICE);
      let look = Visualizer {
         spectrograph: false,
         ..look
      };
      // SAFETY: the caller's window.
      unsafe {
         if look.oscilloscope {
            let place = Place::new(bounds, zoom, faded(WHITE, shown));
            visualizer::draw(window, source, look, &place);
         }
         if source.moves(now) {
            // Discord draws a timeline in every frame, but a voice message only
            // while one of its bars changes.
            if file.is_some() {
               redraw::next_frame(window as *mut _);
            } else {
               redraw::paced_frame(window as *mut _);
            }
         }
      }
   }
}

impl Track {
   /// Takes the next quad of a layer. Once that is complete its bars go in, so
   /// that they have its color and how much of that shows.
   ///
   /// # Safety
   /// `window` is the live window being painted, on its thread.
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_sign_loss,
      reason = "a number of bars"
   )]
   unsafe fn add(&mut self, window: usize, quad: &Quad, look: Visualizer, now: i64) {
      let bounds = quad.get(quad.shape.bounds);
      let [left, _, width, height] = bounds;
      if near(left + width, self.layer[0]) {
         self.layer[0] = left;
         self.layer[2] += width;
         return;
      }
      if !near(left, self.layer[0] + self.layer[2]) {
         self.layer = bounds;
         return;
      }
      self.layer[2] += width;
      let Some(source) = self.source.as_ref().filter(|_| look.spectrograph) else {
         self.whole = self.whole.or(Some(self.layer));
         return;
      };
      let whole = *self.whole.get_or_insert_with(|| {
         let zoom = height / TRACK;
         let bars = (BAR.mul_add(-zoom, self.layer[2]) / (PITCH * zoom)) as usize + 1;
         self.levels = source.levels(now, bars).0;
         self.layer
      });
      if look.spectrograph_color.is_none() {
         let color = faded(quad.get(quad.shape.solid()), under_line(look));
         let ends = self.layer[2];
         // SAFETY: the caller's window.
         unsafe {
            paint_shapes(
               window,
               &grown(whole, &self.levels, |left| left < ends, color),
            );
         }
      }
   }
}

/// What of the bars grows out of `track` above and below, those whose place
/// from its left is `wanted`. The track may be translucent, so nothing goes
/// over it.
#[expect(clippy::cast_precision_loss, reason = "pixels")]
fn grown(track: Floats, levels: &[f32], wanted: impl Fn(f32) -> bool, color: Floats) -> Vec<Shape> {
   let [left, top, _, height] = track;
   let zoom = height / TRACK;
   let round = ROUND * zoom;
   let mut shapes = Vec::new();
   for (index, level) in levels.iter().enumerate() {
      let at = index as f32 * PITCH * zoom;
      let tall = level * (ON_TRACK - TRACK) / 2.0 * zoom;
      if tall < 0.1 || !wanted(at) {
         continue;
      }
      for (top, radii) in [
         (top - tall, [round, round, 0.0, 0.0]),
         (top + height, [0.0, 0.0, round, round]),
      ] {
         shapes.push(Shape {
            // Whole pixels at the sides keep every bar as sharp as the next.
            bounds: [(left + at).floor(), top, (BAR * zoom).round(), tall],
            radii,
            color,
         });
      }
   }
   shapes
}

impl Bars {
   /// Takes the next bar. Whether that changed it.
   fn add(&mut self, quad: &mut Quad, look: Visualizer) -> bool {
      let [left, top, width, height] = quad.get(quad.shape.bounds);
      self.over |= self.own.last().is_some_and(|last| left < last[0]);
      self.own.push([left, top, width, height]);
      let Some(live) = &self.live else {
         return false;
      };
      let nth = nth(left - self.own[0][0], live.gap);
      let mut color = quad.get(quad.shape.solid());
      if look.spectrograph {
         let level = live.levels.get(nth).copied().unwrap_or(0.0);
         let tall = IN_MESSAGE
            .mul_add(live.gap / PITCH, -width)
            .mul_add(level, width);
         let tall = (tall - height).mul_add(live.shown, height);
         let top = (height - tall).mul_add(0.5, top);
         quad.set(quad.shape.bounds, [left, top, width, tall]);
         if look.spectrograph_color.is_some() {
            let part = if same(color, self.rest) { TO_COME } else { 1.0 };
            color = faded(visualizer::own(look.spectrograph_color, color), part);
         }
      }
      // It would show beside a lower bar over it.
      let hidden = !self.over && live.under.get(nth).is_some_and(|&under| under);
      let stays = if hidden { 0.0 } else { under_line(look) };
      color = faded(color, (stays - 1.0).mul_add(live.shown, 1.0));
      quad.set(quad.shape.solid(), color);
      true
   }
}

impl Live {
   /// What `message` shows if it is the one that plays, or falls after it did.
   #[expect(
      clippy::cast_precision_loss,
      reason = "past a second any number is as good"
   )]
   fn of(message: u64, rest: Floats, now: i64) -> Option<Self> {
      SEEN.with_borrow(|all| {
         let seen = all.iter().find(|seen| seen.message == message)?;
         let left = seen.own.first()?[0];
         let gaps = seen.own.windows(2).map(|two| two[1][0] - two[0][0]);
         let gap = gaps.filter(|gap| *gap > 0.0).fold(f32::MAX, f32::min);
         let plays = rest[3] > PLAYS;
         if !(plays || seen.shown > 0.0) || gap >= f32::MAX {
            return None;
         }
         let nth = |bar: &Floats| nth(bar[0] - left, gap);
         let bars = seen.own.iter().map(nth).max()? + 1;
         let (levels, heard) = VOICE.levels(now, bars);
         let before = |one: &Seen| one.message != message && now - one.played < SWITCH;
         let shown = if plays && heard >= 1.0 && !all.iter().any(before) {
            1.0
         } else {
            seen.shown - (now - seen.at) as f32 / FALL
         };
         // The upper layer starts over from the left.
         let upper = seen.own.windows(2).position(|two| two[1][0] < two[0][0]);
         let mut under = vec![false; bars];
         for bar in &seen.own[upper.map_or(seen.own.len(), |last| last + 1)..] {
            under[nth(bar)] = true;
         }
         (shown > 0.0).then_some(Self {
            levels,
            under,
            shown,
            gap,
         })
      })
   }
}

/// Remembers how `message` was painted at `now`.
fn see(message: u64, own: Vec<Floats>, shown: f32, plays: bool, now: i64) {
   SEEN.with_borrow_mut(|all| {
      let before = all.iter().position(|seen| seen.message == message);
      let before = before.map(|at| all.remove(at).played);
      let played = if plays {
         now
      } else {
         before.unwrap_or(now - SWITCH)
      };
      all.truncate(MOST);
      all.insert(0, Seen {
         message,
         own,
         shown,
         at: now,
         played,
      });
   });
}

/// The place of player `id`, painted at `top`, among those of `message`.
fn place(message: u64, id: u64, top: f32) -> usize {
   CARDS.with_borrow_mut(|cards| {
      if !cards.iter().any(|card| card.id == id) {
         if cards.len() >= MOST {
            cards.clear();
         }
         cards.push(Card { message, id, top });
         cards.sort_by(|a, b| a.top.total_cmp(&b.top));
      }
      let of = cards.iter().filter(|card| card.message == message);
      of.take_while(|card| card.id != id).count()
   })
}
