//! What Discord plays or records, drawn as it sounds: a spectrograph, how loud
//! each pitch is as a row of bars, and an oscilloscope, the wave as a line.
//!
//! The thread that has the samples feeds a [`Source`], and [`draw`] paints it
//! from inside the paint of the element it belongs to, each sample as it is
//! heard. Silence is flat, and a quiet sound is drawn as quiet.

mod source;
mod spectrum;

use std::sync::PoisonError;

use phoenix_runtime::Visualizer;
use phoenix_themes::Color;

pub use self::source::{
   Source,
   now,
};
use crate::{
   elements::{
      Shape,
      paint_shapes,
   },
   mana_theme::color_to_hsla,
};

/// The bars of Discord's own waveforms, in its pixels: how wide one is, how far
/// from the left of one to the next, and how round.
const BAR: f32 = 2.0;
const PITCH: f32 = 6.0;
const ROUND: f32 = 1.0;
const LINE: f32 = 1.5;
/// What the line leaves of the opacity of the bars under it, to stand out.
pub const UNDER_LINE: f32 = 0.5;
/// More bars or pixels than a window is across, for a size that was misread.
const MOST: usize = 8192;
/// How many microseconds a full bar takes to fall.
pub const FALL: f32 = 400_000.0;

/// Where a [`Source`] is drawn, and the theme's color for it: a hue,
/// saturation, lightness and alpha.
#[derive(Clone, Copy, Debug)]
pub struct Place {
   /// Left, top, width and height in the window's pixels. Nothing is painted
   /// outside.
   pub bounds: [f32; 4],
   /// How many of those one of Discord's pixels is.
   pub zoom:   f32,
   pub color:  [f32; 4],
}

impl Place {
   pub const fn new(bounds: [f32; 4], zoom: f32, color: [f32; 4]) -> Self {
      Self {
         bounds,
         zoom,
         color,
      }
   }
}

/// What the last drawing showed, for the next to move on from.
struct Shown {
   /// The height of each bar, from 0 to 1.
   levels: Vec<f32>,
   /// The sample heard last.
   at:     i64,
   /// 1 while the sound plays, then falling to 0 with the bars.
   life:   f32,
   /// When it was drawn.
   drawn:  i64,
}

impl Shown {
   const fn new() -> Self {
      Self {
         levels: Vec::new(),
         at:     0,
         life:   0.0,
         drawn:  0,
      }
   }

   /// Moves on to what is heard of `source` at `now`, in `bars` bars.
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_precision_loss,
      reason = "past a second any number is as good"
   )]
   fn advance(&mut self, source: &Source, now: i64, bars: usize) {
      let fallen = (now - self.drawn) as f32 / FALL;
      self.drawn = now;
      let heard = source.heard(now);
      if heard.is_some() {
         source.falls_until(now + FALL as i64);
      }
      self.at = heard.unwrap_or(self.at);
      self.life = heard.map_or_else(|| (self.life - fallen).max(0.0), |_| 1.0);
      if bars == 0 {
         return;
      }
      let rate = source.rate();
      let heard = heard
         .map(|at| spectrum::levels(&source.around(at, spectrum::levels_span(rate)), rate, bars));
      self.levels.resize(bars, 0.0);
      for (bar, level) in self.levels.iter_mut().enumerate() {
         *level = (*level - fallen).max(heard.as_ref().map_or(0.0, |heard| heard[bar]));
      }
   }
}

/// `color`, or the theme's when there is none.
pub fn own(color: Option<u32>, theme: [f32; 4]) -> [f32; 4] {
   color.map_or(theme, |rgb| {
      color_to_hsla(Color::from_rgba_u32(rgb << 8 | 0xFF), None)
   })
}

impl Source {
   /// How tall each of `bars` bars is at `now`, from 0 to 1, and how much of
   /// it shows: 1 while it plays, falling to 0 after.
   pub fn levels(&self, now: i64, bars: usize) -> (Vec<f32>, f32) {
      self.arm();
      let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
      shown.advance(self, now, bars);
      (shown.levels.clone(), shown.life)
   }

   /// What there is to paint of it in `place` at `now`, nothing once it
   /// stopped and fell flat, and whether that still moves.
   #[expect(
      clippy::cast_possible_truncation,
      clippy::cast_precision_loss,
      clippy::cast_sign_loss,
      reason = "pixels"
   )]
   fn picture(&self, look: Visualizer, place: &Place, now: i64) -> (Vec<Shape>, bool) {
      let [left, top, width, height] = place.bounds;
      let bar = BAR * place.zoom;
      let (middle, pitch, stroke) = (top + height / 2.0, PITCH * place.zoom, LINE * place.zoom);
      let bars = if look.spectrograph {
         (((width - bar) / pitch + 1.0) as usize).min(MOST)
      } else {
         0
      };
      let mut shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
      shown.advance(self, now, bars);
      let (at, life) = (shown.at, shown.life);
      if life == 0.0 {
         return (Vec::new(), false);
      }
      let mut shapes = Vec::new();
      let [hue, saturation, lightness, alpha] = own(look.spectrograph_color, place.color);
      let dim = if look.oscilloscope { UNDER_LINE } else { 1.0 };
      for (index, level) in shown.levels.iter().take(bars).enumerate() {
         let tall = level.mul_add(height - bar, bar);
         shapes.push(Shape {
            // Whole pixels at the sides keep every bar as sharp as the next.
            bounds: [
               (index as f32).mul_add(pitch, left).floor(),
               middle - tall / 2.0,
               bar.round().max(1.0),
               tall,
            ],
            radii:  [ROUND * place.zoom; 4],
            color:  [hue, saturation, lightness, alpha * dim],
         });
      }
      drop(shown);
      if look.oscilloscope {
         let rate = self.rate();
         let wave = self.around(at, spectrum::trace_span(rate));
         let reach = (height - stroke) / 2.0 * life;
         let columns = ((width - stroke + 1.0) as usize).min(MOST);
         let columns = spectrum::trace(&wave, rate, columns);
         let [hue, saturation, lightness, alpha] = own(look.oscilloscope_color, place.color);
         shapes.extend(columns.iter().enumerate().map(|(column, [low, high])| {
            Shape {
               bounds: [
                  left + column as f32,
                  high.mul_add(-reach, middle) - stroke / 2.0,
                  stroke,
                  (high - low).mul_add(reach, stroke),
               ],
               radii:  [stroke / 2.0; 4],
               color:  [hue, saturation, lightness, alpha * life],
            }
         }));
      }
      (shapes, true)
   }
}

/// Paints what `source` sounds like now over what `window` shows so far.
/// Whether it still moves, and wants another frame.
///
/// # Safety
/// `window` is the live window being painted, on its thread.
pub unsafe fn draw(window: usize, source: &Source, look: Visualizer, place: &Place) -> bool {
   source.arm();
   let (shapes, moves) = source.picture(look, place, now());
   // SAFETY: forwarded from the caller.
   unsafe { paint_shapes(window, &shapes) };
   moves
}

#[cfg(test)]
mod tests {
   use super::{
      spectrum::tests::tones,
      *,
   };

   const SECOND: i64 = 1_000_000;
   const BOTH: Visualizer = Visualizer {
      oscilloscope:       true,
      spectrograph:       true,
      oscilloscope_color: None,
      spectrograph_color: Some(0xFF_00_00),
   };
   const GRAY: [f32; 4] = [0.0, 0.0, 0.5, 1.0];

   /// A second of `wave`'s tones, played from time 0 on.
   fn playing(wave: &[(f32, f32)]) -> Source {
      let source = Source::new();
      source.arm();
      let samples = tones(wave, 48_000, 0..48_000).into_iter();
      source.queue(samples, 1, 48_000, 0, Some(SECOND));
      source.end();
      source
   }

   #[test]
   fn stays_in_its_bounds_and_is_flat_in_silence() {
      let loud = playing(&[(60.0, 1.0), (700.0, 1.0), (9_000.0, 1.0)]);
      let silent = playing(&[]);
      for zoom in [0.8, 1.0, 1.1, 1.5] {
         for size in [[241.0, 26.0], [676.0, 32.0], [31.0, 48.0], [1.0, 26.0]] {
            let [left, top, width, height] = [100.0, 50.0, size[0], size[1]];
            let place = Place::new([left, top, width, height], zoom, GRAY);
            let (shapes, moves) = loud.picture(BOTH, &place, SECOND / 2);
            assert!(moves);
            for Shape {
               bounds: [x, y, w, h],
               ..
            } in shapes
            {
               let fits = x >= left && x + w <= left + width && y >= top - 0.01;
               assert!(
                  fits && y + h <= top + height + 0.01,
                  "{x} {y} {w} {h} at {zoom}"
               );
            }
            let tallest = silent.picture(BOTH, &place, SECOND / 2).0.into_iter();
            let tallest = tallest.map(|shape| shape.bounds[3]).fold(0.0, f32::max);
            assert!(tallest <= BAR * zoom, "{tallest} px of silence");
         }
      }
   }

   /// Bars rise at once and fall smoothly, and what stopped is not drawn.
   #[test]
   fn falls_after_a_pause_and_is_then_gone() {
      let source = playing(&[(440.0, 0.5)]);
      let place = Place::new([0.0, 0.0, 241.0, 26.0], 1.0, GRAY);
      let bars = Visualizer {
         oscilloscope: false,
         ..BOTH
      };
      let tallest = |now| {
         let (shapes, moves) = source.picture(bars, &place, now);
         let tallest = shapes
            .iter()
            .map(|shape| shape.bounds[3])
            .fold(0.0, f32::max);
         assert_eq!(moves, tallest > 0.0);
         tallest
      };
      let heights = [0, 1, 2, 3].map(|tenth| tallest(SECOND - 100 + tenth * SECOND / 10));
      assert!(
         heights[0] > 20.0 && heights.is_sorted_by(|a, b| a > b),
         "{heights:?}"
      );
      assert_eq!(tallest(SECOND + SECOND / 2), 0.0);
   }

   #[test]
   fn colors_are_the_themes_unless_chosen() {
      let source = playing(&[(440.0, 0.5)]);
      let place = Place::new([0.0, 0.0, 120.0, 26.0], 1.0, GRAY);
      let colors = |look| {
         let mut colors = Vec::new();
         for Shape { color, .. } in source.picture(look, &place, SECOND / 2).0 {
            if colors.last() != Some(&color) {
               colors.push(color);
            }
         }
         colors
      };
      let theme = Visualizer {
         spectrograph_color: None,
         ..BOTH
      };
      let under = [0.0, 0.0, 0.5, UNDER_LINE];
      assert_eq!(colors(theme), [under, GRAY]);
      let [hue, saturation, lightness, _] = own(BOTH.spectrograph_color, GRAY);
      assert_eq!(colors(BOTH), [
         [hue, saturation, lightness, UNDER_LINE],
         GRAY
      ]);
   }
}
