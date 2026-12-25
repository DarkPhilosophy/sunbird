//! What a stretch of sound looks like: how loud each pitch in it is, and its
//! wave.

#![expect(
   clippy::cast_possible_truncation,
   clippy::cast_precision_loss,
   clippy::cast_sign_loss,
   clippy::suboptimal_flops,
   reason = "a few thousand samples and bars, none negative, and mul_add is a call into libm on \
             x86-64"
)]

use std::{
   f32::consts::PI,
   sync::LazyLock,
};

/// The samples of the longest spectrum, 85 ms of 48 kHz: long enough to tell
/// low notes apart, short enough to follow a beat.
const LONGEST: usize = 4096;
/// The pitches of the first and the last bar, in hertz. Every octave between
/// them is as wide, the way it is heard.
const LOWEST: f32 = 50.0;
const HIGHEST: f32 = 14_000.0;
/// How far below a full-scale tone an empty and a full bar are, in decibels.
const EMPTY: f32 = -66.0;
const FULL: f32 = -18.0;
/// The decibels sound loses with each octave up, given back so that music
/// fills every bar about alike.
const TILT: f32 = 3.0;

/// How many periods of the lowest tone that stands still, and how many of
/// the line itself, go into a second.
const LOWEST_STILL: u32 = 50;
const LINES: u32 = 43;
/// The line fills its height from this loud on. Below, it is as flat as the
/// sound is quiet.
const FILLS: f32 = 0.25;

/// `exp(-iπk / 2048)`: every transform takes its steps round the half circle
/// from here.
static TURNS: LazyLock<Vec<[f32; 2]>> = LazyLock::new(|| {
   let steps = LONGEST / 2;
   let turn = |step| {
      let (sin, cos) = (PI * step as f32 / steps as f32).sin_cos();
      [cos, -sin]
   };
   (0..steps).map(turn).collect()
});

/// How many samples [`levels`] takes at `rate`, a power of two.
pub fn levels_span(rate: u32) -> u32 {
   (rate / 12).next_power_of_two().min(LONGEST as u32)
}

/// How loud `count` bands of `wave` are from the lowest pitch up, each from 0
/// to 1.
pub fn levels(wave: &[f32], rate: u32, count: usize) -> Vec<f32> {
   let turns = TURNS.iter().step_by(LONGEST / wave.len());
   // A Hann window: without it a tone would leak into every bar.
   let rises = turns.clone().map(|[cos, _]| 0.5 - 0.5 * cos);
   let falls = turns.map(|[cos, _]| 0.5 + 0.5 * cos);
   let mut bins = wave
      .iter()
      .zip(rises.chain(falls))
      .map(|(sample, fade)| [sample * fade, 0.0])
      .collect::<Vec<_>>();
   transform(&mut bins);
   let size = wave.len() as f32;
   let per_bin = rate as f32 / size;
   // Of a full-scale tone, the window leaves a quarter of the samples' sum.
   let power = |bin: usize| {
      let [re, im] = if bin < wave.len() / 2 {
         bins[bin]
      } else {
         [0.0; 2]
      };
      (re * re + im * im) * 16.0 / (size * size)
   };
   let edge = |band: usize| LOWEST * (HIGHEST / LOWEST).powf(band as f32 / count as f32) / per_bin;
   let level = |band: usize| {
      let (from, to) = (edge(band), edge(band + 1));
      let middle = f32::midpoint(from, to);
      let loudest = if to - from < 1.0 {
         // Low bars are closer than bins, and would show one bin twice.
         let (bin, part) = (middle as usize, middle.fract());
         power(bin) * (1.0 - part) + power(bin + 1) * part
      } else {
         (from.ceil() as usize..to.ceil() as usize)
            .map(power)
            .fold(0.0, f32::max)
      };
      let decibels = 10.0 * loudest.log10() + TILT * (middle * per_bin / 1000.0).log2();
      ((decibels - EMPTY) / (FULL - EMPTY)).clamp(0.0, 1.0)
   };
   (0..count).map(level).collect()
}

/// Turns samples into bins in place, by the radix-2 fast Fourier transform.
fn transform(bins: &mut [[f32; 2]]) {
   let shift = usize::BITS - bins.len().trailing_zeros();
   for index in 0..bins.len() {
      let other = index.reverse_bits() >> shift;
      if index < other {
         bins.swap(index, other);
      }
   }
   let mut half = 1;
   while half < bins.len() {
      for pair in bins.chunks_exact_mut(2 * half) {
         let (even, odd) = pair.split_at_mut(half);
         let turns = TURNS.iter().step_by(TURNS.len() / half);
         for ((even, odd), [cos, sin]) in even.iter_mut().zip(odd).zip(turns) {
            let turned = [odd[0] * cos - odd[1] * sin, odd[0] * sin + odd[1] * cos];
            *odd = [even[0] - turned[0], even[1] - turned[1]];
            *even = [even[0] + turned[0], even[1] + turned[1]];
         }
      }
      half *= 2;
   }
}

/// How many samples [`trace`] takes at `rate`.
pub const fn trace_span(rate: u32) -> u32 {
   2 * (rate / LOWEST_STILL) + rate / LINES + 2
}

/// `wave` as a line of `count` columns, the lowest and the highest point of
/// each from -1 to 1. It starts where the wave rises through zero after its
/// deepest trough, so that a steady tone stands still.
pub fn trace(wave: &[f32], rate: u32, count: usize) -> Vec<[f32; 2]> {
   let period = (rate / LOWEST_STILL) as usize;
   let trough = (0..period)
      .min_by(|&a, &b| wave[a].total_cmp(&wave[b]))
      .unwrap_or(0);
   let start = (trough + 1..trough + period)
      .find(|&index| wave[index - 1] < 0.0 && wave[index] >= 0.0)
      .unwrap_or(trough);
   let wave = &wave[start..];
   let step = (rate / LINES) as f32 / count as f32;
   let value = |at: f32| {
      let index = at as usize;
      wave[index] + (wave[index + 1] - wave[index]) * at.fract()
   };
   let widen = |[low, high]: [f32; 2], value: f32| [low.min(value), high.max(value)];
   let mut columns = (0..count)
      .map(|column| {
         let (from, to) = (column as f32 * step, (column + 1) as f32 * step);
         let inside = wave[from.ceil() as usize..to.ceil() as usize]
            .iter()
            .copied();
         inside.fold(widen([value(from); 2], value(to)), widen)
      })
      .collect::<Vec<_>>();
   let loudest = columns
      .iter()
      .flatten()
      .fold(FILLS, |loudest, value| loudest.max(value.abs()));
   for value in columns.iter_mut().flatten() {
      *value /= loudest;
   }
   columns
}

#[cfg(test)]
pub mod tests {
   use std::ops::Range;

   use super::*;

   /// Samples of tones, each a pitch in hertz and its height.
   pub fn tones(tones: &[(f32, f32)], rate: u32, samples: Range<u32>) -> Vec<f32> {
      let sample = |index: u32| {
         let turn = |pitch: f32| 2.0 * PI * (pitch * index as f32 / rate as f32).fract();
         tones
            .iter()
            .map(|&(pitch, tall)| turn(pitch).sin() * tall)
            .sum()
      };
      samples.map(sample).collect()
   }

   /// The bar `pitch` belongs to, of `count`.
   fn bar(pitch: f32, count: usize) -> usize {
      ((pitch / LOWEST).ln() / (HIGHEST / LOWEST).ln() * count as f32) as usize
   }

   #[test]
   fn a_tone_stands_in_its_own_bar() {
      for rate in [8_000, 16_000, 32_000, 44_100, 48_000] {
         for pitch in [61.0, 110.0, 440.0, 1_000.0, 3_100.0, 9_000.0, 13_500.0] {
            if pitch * 2.0 > rate as f32 {
               continue;
            }
            for count in [29, 40, 112] {
               let wave = tones(&[(pitch, 0.05)], rate, 7..levels_span(rate) + 7);
               let levels = levels(&wave, rate, count);
               let tallest = (0..count)
                  .max_by(|&a, &b| levels[a].total_cmp(&levels[b]))
                  .unwrap();
               let own = bar(pitch, count);
               assert!(
                  tallest.abs_diff(own) <= 1 && levels[tallest] > 0.5,
                  "{pitch} Hz at {rate}: bar {tallest} of {count}, not {own}"
               );
            }
         }
      }
   }

   #[test]
   fn two_tones_are_two_peaks_and_silence_is_flat() {
      let wave = tones(&[(300.0, 0.1), (4_000.0, 0.03)], 48_000, 0..4096);
      let levels_of = |wave: &[f32]| levels(wave, 48_000, 40);
      let heard = levels_of(&wave);
      let peaks = (1..39).filter(|&at| heard[at] > heard[at - 1] && heard[at] >= heard[at + 1]);
      assert_eq!(peaks.collect::<Vec<_>>(), [
         bar(300.0, 40),
         bar(4_000.0, 40)
      ]);
      assert_eq!(levels_of(&[0.0; 4096]), [0.0; 40]);
      // As quiet as the noise of 16-bit sound.
      let hiss =
         (0..4096_u32).map(|index| (index.wrapping_mul(2_654_435_761) >> 31) as f32 / 32_768.0);
      assert_eq!(levels_of(&hiss.collect::<Vec<_>>()), [0.0; 40]);
   }

   #[test]
   fn a_steady_tone_stands_still() {
      let line = |from, tall| {
         let tone = [(220.0, tall), (440.0, tall / 2.0)];
         let wave = tones(&tone, 48_000, from..from + trace_span(48_000));
         trace(&wave, 48_000, 240)
      };
      let first = line(0, 0.5);
      for from in [21, 76, 131, 800, 10_000] {
         let later = line(from, 0.5);
         let far = first.iter().flatten().zip(later.iter().flatten());
         let far = far.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
         assert!(far < 0.1, "{from} samples later the line is {far} off");
      }
      let tall = |line: &[[f32; 2]]| {
         line
            .iter()
            .flatten()
            .fold(0.0, |tall: f32, at| tall.max(at.abs()))
      };
      assert!(
         (tall(&first) - 1.0).abs() < 1.0e-6,
         "a loud wave fills the height"
      );
      assert!(tall(&line(0, 0.005)) < 0.05, "a quiet one is not blown up");
      assert_eq!(trace(&[0.0; 4096], 48_000, 240), [[0.0; 2]; 240]);
   }
}
