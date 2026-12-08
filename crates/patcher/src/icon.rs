//! Draws the user's image into the files Discord's launcher icon comes from.
//!
//! Only file contents change: the manifest and resource table keep pointing at
//! Discord's icon resources, and each bitmap they list is drawn again at its
//! own size. An adaptive icon keeps its background layer and gets an opaque
//! foreground, so the background never shows.

use std::{
   collections::{
      HashMap,
      HashSet,
   },
   io::Cursor,
};

use crate::{
   Error,
   ICON,
   arsc::{
      Resources,
      Value,
   },
   manifest::{
      self,
      Tag,
   },
   zip::Entry,
};

const ATTR_ICON: u32 = 0x0101_0002;
const ATTR_ROUND_ICON: u32 = 0x0101_052C;
const ATTR_DRAWABLE: u32 = 0x0101_0199;

/// Bounds the decode buffer at 64 MiB.
const MAX_SIDE: u32 = 4096;
/// The largest file drawn is a 108 dp foreground at xxxhdpi.
const KEPT_SIDE: u16 = 432;

/// An image to use as the launcher icon.
pub struct Icon {
   png:    Vec<u8>,
   side:   u16,
   /// Premultiplied RGBA, `side` by `side`.
   pixels: Vec<[f32; 4]>,
}

impl Icon {
   /// Decodes a PNG, cropped to the square at its centre.
   pub fn from_png(png: Vec<u8>) -> Result<Self, Error> {
      let invalid = |err: png::DecodingError| Error::Icon(err.to_string());
      let mut decoder = png::Decoder::new(Cursor::new(&png[..]));
      decoder.set_transformations(png::Transformations::normalize_to_color8());
      let mut reader = decoder.read_info().map_err(invalid)?;
      let (width, height) = reader.info().size();
      if width > MAX_SIDE || height > MAX_SIDE {
         return Err(Error::Icon(format!(
            "{width}x{height} is larger than {MAX_SIDE}x{MAX_SIDE}"
         )));
      }
      let mut buffer = vec![0; reader.output_buffer_size().ok_or(Error::Overflow)?];
      let frame = reader.next_frame(&mut buffer).map_err(invalid)?;
      let channels = match frame.color_type {
         png::ColorType::Grayscale => 1,
         png::ColorType::GrayscaleAlpha => 2,
         png::ColorType::Rgb => 3,
         png::ColorType::Rgba => 4,
         png::ColorType::Indexed => return Err(Error::Icon("palette was not expanded".into())),
      };
      let side = u16::try_from(frame.width.min(frame.height)).map_err(|_| Error::Overflow)?;
      if side == 0 {
         return Err(Error::Icon("the image is empty".into()));
      }
      let left = (frame.width as usize - usize::from(side)) / 2;
      let top = (frame.height as usize - usize::from(side)) / 2;
      let kept = side.min(KEPT_SIDE);
      let pixels = resample(side, kept, |x, y| {
         let at = (top + usize::from(y)) * frame.line_size + (left + usize::from(x)) * channels;
         let [red, green, blue, alpha] = match buffer.get(at..at + channels) {
            Some(&[gray]) => [gray, gray, gray, u8::MAX],
            Some(&[gray, alpha]) => [gray, gray, gray, alpha],
            Some(&[red, green, blue]) => [red, green, blue, u8::MAX],
            Some(&[red, green, blue, alpha]) => [red, green, blue, alpha],
            _ => [0; 4],
         };
         let alpha = f32::from(alpha) / 255.0;
         [
            f32::from(red) / 255.0 * alpha,
            f32::from(green) / 255.0 * alpha,
            f32::from(blue) / 255.0 * alpha,
            alpha,
         ]
      });
      Ok(Self {
         png,
         side: kept,
         pixels,
      })
   }

   /// The image drawn as `shape`, `side` pixels square, as a PNG.
   pub fn render(&self, shape: Shape, side: u16) -> Result<Vec<u8>, Error> {
      let pixels = match shape {
         Shape::Square => self.resized(side),
         Shape::Round => {
            let mut pixels = self.resized(side);
            let radius = f32::from(side) / 2.0;
            for (y, row) in (0..side).zip(pixels.chunks_mut(usize::from(side))) {
               for (x, pixel) in (0..side).zip(row) {
                  let distance = (f32::from(x) + 0.5 - radius).hypot(f32::from(y) + 0.5 - radius);
                  let coverage = (radius - distance + 0.5).clamp(0.0, 1.0);
                  *pixel = pixel.map(|channel| channel * coverage);
               }
            }
            pixels
         },
         Shape::Foreground => {
            // Launchers show only the middle 72 dp of the 108 dp layer.
            let inner = u16::try_from((u32::from(side) * 72 + 54) / 108)
               .map_err(|_| Error::Overflow)?
               .max(1);
            let margin = (side - inner) / 2;
            let image = self.resized(inner);
            let mut pixels = Vec::with_capacity(usize::from(side) * usize::from(side));
            for y in 0..side {
               let row = usize::from(y.saturating_sub(margin).min(inner - 1)) * usize::from(inner);
               for x in 0..side {
                  let [red, green, blue, alpha] =
                     image[row + usize::from(x.saturating_sub(margin).min(inner - 1))];
                  pixels.push([
                     red + 1.0 - alpha,
                     green + 1.0 - alpha,
                     blue + 1.0 - alpha,
                     1.0,
                  ]);
               }
            }
            pixels
         },
      };
      encode(side, &pixels)
   }

   fn resized(&self, side: u16) -> Vec<[f32; 4]> {
      let from = usize::from(self.side);
      resample(self.side, side, |x, y| {
         self.pixels[usize::from(y) * from + usize::from(x)]
      })
   }
}

/// What a launcher icon file shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
   Square,
   /// Masked to a circle, for `android:roundIcon`.
   Round,
   /// An adaptive icon's foreground layer.
   Foreground,
}

impl Shape {
   const fn dp(self) -> u32 {
      match self {
         Self::Square | Self::Round => 48,
         Self::Foreground => 108,
      }
   }
}

#[derive(Clone, Copy)]
struct Target {
   shape:   Shape,
   density: u16,
}

/// Reads a file from each split that has it, base first.
pub type Files<'f> = dyn FnMut(&str) -> Result<Vec<Vec<u8>>, Error> + 'f;

/// The files of Discord's launcher icon, by path in the APK, and how to draw
/// the icon into each. The default draws nothing.
#[derive(Default)]
pub struct Plan<'a> {
   icon:    Option<&'a Icon>,
   targets: HashMap<String, Target>,
   drawn:   usize,
}

impl<'a> Plan<'a> {
   /// Finds the files `<application>`'s icon and round icon come from.
   pub fn new(
      icon: &'a Icon,
      files: &mut Files<'_>,
      log: &mut dyn FnMut(&str),
   ) -> Result<Self, Error> {
      let manifest = files("AndroidManifest.xml")?
         .into_iter()
         .next()
         .ok_or_else(|| Error::Manifest("no AndroidManifest.xml".into()))?;
      let application = manifest::tags(&manifest)?
         .into_iter()
         .find(|tag| tag.is("application"));
      let tables = files("resources.arsc")?;
      let tables = tables
         .iter()
         .map(|table| Resources::parse(table))
         .collect::<Result<Vec<_>, Error>>()?;

      let mut plan = Self {
         icon:    Some(icon),
         targets: HashMap::new(),
         drawn:   0,
      };
      let mut foregrounds = HashSet::new();
      for (attribute, shape) in [(ATTR_ICON, Shape::Square), (ATTR_ROUND_ICON, Shape::Round)] {
         let Some(id) = application
            .as_ref()
            .and_then(|tag| tag.reference(attribute))
         else {
            continue;
         };
         for (density, path) in resolve(&tables, id)? {
            if is_bitmap(&path) {
               plan.add(path, shape, density);
               continue;
            }
            let Some(xml) = is_extension(&path, "xml")
               .then(|| files(&path))
               .transpose()?
               .and_then(|copies| copies.into_iter().next())
            else {
               continue;
            };
            let tags = manifest::tags(&xml).map_err(|err| {
               let reason = match err {
                  Error::Manifest(reason) => reason,
                  other => other.to_string(),
               };
               Error::Icon(format!("{path}: {reason}"))
            })?;
            let Some(foreground) = adaptive_foreground(&tags) else {
               log(&format!(
                  "icon: left {path} as it is, since it is not an adaptive icon with a foreground \
                   drawable"
               ));
               continue;
            };
            if !foregrounds.insert(foreground) {
               continue;
            }
            for (density, path) in resolve(&tables, foreground)? {
               if is_bitmap(&path) {
                  plan.add(path, Shape::Foreground, density);
               } else {
                  log(&format!(
                     "icon: left {path} as it is, since only bitmaps are drawn"
                  ));
               }
            }
         }
      }
      if plan.targets.is_empty() {
         log("icon: found no launcher icon bitmaps, so Discord's icon stays");
      }
      Ok(plan)
   }

   fn add(&mut self, path: String, shape: Shape, density: u16) {
      // Android scales the default configuration as mdpi. Any-density and
      // no-density bitmaps, and densities outside ldpi to xxxhdpi, stay.
      let density = match density {
         0 => 160,
         120..=640 => density,
         _ => return,
      };
      self
         .targets
         .entry(path)
         .or_insert(Target { shape, density });
   }

   /// The icon drawn for the file at `path`, when it is one of the launcher
   /// icon's.
   pub fn draw(&mut self, path: &str) -> Result<Option<Vec<u8>>, Error> {
      let (Some(icon), Some(target)) = (self.icon, self.targets.get(path)) else {
         return Ok(None);
      };
      let side = (target.shape.dp() * u32::from(target.density) + 80) / 160;
      let png = icon.render(
         target.shape,
         u16::try_from(side).map_err(|_| Error::Overflow)?,
      )?;
      self.drawn += 1;
      Ok(Some(png))
   }

   /// `entry`, with the icon drawn into it when it is a launcher icon file.
   pub fn redraw<'e>(&mut self, entry: Entry<'e>) -> Result<Entry<'e>, Error> {
      match self.draw(&entry.name)? {
         Some(png) => Entry::stored(entry.name, png),
         None => Ok(entry),
      }
   }

   /// The image as given, kept in the APK so an in-app Discord update can
   /// draw it again.
   pub fn asset(&self) -> Result<Option<Entry<'static>>, Error> {
      self
         .icon
         .map(|icon| Entry::stored(ICON.to_owned(), icon.png.clone()))
         .transpose()
   }

   pub fn report(&self, log: &mut dyn FnMut(&str)) {
      if self.icon.is_some() {
         log(&format!("icon: replaced {} file(s)", self.drawn));
      }
   }
}

/// The strings resource `id` holds in every table and configuration, with
/// each configuration's density, following references.
fn resolve(tables: &[Resources<'_>], id: u32) -> Result<Vec<(u16, String)>, Error> {
   let (mut pending, mut seen, mut found) = (vec![id], HashSet::new(), Vec::new());
   while let Some(id) = pending.pop() {
      if !seen.insert(id) {
         continue;
      }
      for table in tables {
         for (density, value) in table.values(id)? {
            match value {
               Value::String(path) => found.push((density, path)),
               Value::Reference(next) => pending.push(next),
            }
         }
      }
   }
   Ok(found)
}

fn adaptive_foreground(tags: &[Tag]) -> Option<u32> {
   if !tags.first()?.is("adaptive-icon") {
      return None;
   }
   tags
      .iter()
      .find(|tag| tag.is("foreground"))?
      .reference(ATTR_DRAWABLE)
}

/// Android's bitmap decoder reads a PNG under either name. A nine-patch needs
/// chunks this drawing lacks.
fn is_bitmap(path: &str) -> bool {
   match path.rsplit_once('.') {
      Some((stem, extension)) if extension.eq_ignore_ascii_case("png") => !stem.ends_with(".9"),
      _ => is_extension(path, "webp"),
   }
}

fn is_extension(path: &str, wanted: &str) -> bool {
   path
      .rsplit_once('.')
      .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case(wanted))
}

/// Area-averages the `from`-pixel square `pixel` reads to `to` pixels square.
fn resample(from: u16, to: u16, pixel: impl Fn(u16, u16) -> [f32; 4]) -> Vec<[f32; 4]> {
   let taps = taps(from, to);
   let width = usize::from(to);
   let mut rows = Vec::with_capacity(usize::from(from) * width);
   for y in 0..from {
      for column in &taps {
         rows.push(weighted(
            column.iter().map(|&(x, weight)| (pixel(x, y), weight)),
         ));
      }
   }
   let mut out = Vec::with_capacity(width * width);
   for row in &taps {
      for x in 0..width {
         out.push(weighted(
            row.iter()
               .map(|&(y, weight)| (rows[usize::from(y) * width + x], weight)),
         ));
      }
   }
   out
}

/// For each of `to` pixels, the `from` pixels under it and their share of it.
fn taps(from: u16, to: u16) -> Vec<Vec<(u16, f32)>> {
   let scale = f32::from(from) / f32::from(to);
   (0..to)
      .map(|at| {
         let start = f32::from(at) * scale;
         let end = start + scale;
         let mut taps = (0..from)
            .filter_map(|source| {
               let cover = end.min(f32::from(source) + 1.0) - start.max(f32::from(source));
               (cover > 0.0).then_some((source, cover))
            })
            .collect::<Vec<_>>();
         let total = taps.iter().map(|&(_, cover)| cover).sum::<f32>();
         for (_, cover) in &mut taps {
            *cover /= total;
         }
         taps
      })
      .collect()
}

#[expect(
   clippy::suboptimal_flops,
   reason = "wasm has no fused multiply-add, so mul_add becomes a slow libm call"
)]
fn weighted(samples: impl Iterator<Item = ([f32; 4], f32)>) -> [f32; 4] {
   let mut sum = [0.0; 4];
   for (pixel, weight) in samples {
      for (total, channel) in sum.iter_mut().zip(pixel) {
         *total += channel * weight;
      }
   }
   sum
}

fn encode(side: u16, pixels: &[[f32; 4]]) -> Result<Vec<u8>, Error> {
   let mut data = Vec::with_capacity(pixels.len() * 4);
   for &[red, green, blue, alpha] in pixels {
      let straight = |channel: f32| if alpha > 0.0 { channel / alpha } else { 0.0 };
      data.extend([
         byte(straight(red)),
         byte(straight(green)),
         byte(straight(blue)),
         byte(alpha),
      ]);
   }
   let failed = |err: png::EncodingError| Error::Icon(err.to_string());
   let mut png = Vec::new();
   let mut encoder = png::Encoder::new(&mut png, u32::from(side), u32::from(side));
   encoder.set_color(png::ColorType::Rgba);
   encoder.set_depth(png::BitDepth::Eight);
   let mut writer = encoder.write_header().map_err(failed)?;
   writer.write_image_data(&data).map_err(failed)?;
   writer.finish().map_err(failed)?;
   Ok(png)
}

#[expect(
   clippy::cast_possible_truncation,
   clippy::cast_sign_loss,
   reason = "clamped to 0..=255 first"
)]
fn byte(channel: f32) -> u8 {
   (channel * 255.0).round().clamp(0.0, 255.0) as u8
}

#[cfg(test)]
mod tests {
   use super::*;

   fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
      let mut data = Vec::new();
      for y in 0..height {
         for x in 0..width {
            data.extend(pixel(x, y));
         }
      }
      let mut out = Vec::new();
      let mut encoder = png::Encoder::new(&mut out, width, height);
      encoder.set_color(png::ColorType::Rgba);
      encoder.set_depth(png::BitDepth::Eight);
      let mut writer = encoder.write_header().unwrap();
      writer.write_image_data(&data).unwrap();
      writer.finish().unwrap();
      out
   }

   /// A drawn PNG's side and RGBA pixels.
   fn decode(png: &[u8]) -> (u32, Vec<[u8; 4]>) {
      let mut reader = png::Decoder::new(Cursor::new(png)).read_info().unwrap();
      let mut buffer = vec![0; reader.output_buffer_size().unwrap()];
      let frame = reader.next_frame(&mut buffer).unwrap();
      assert_eq!(
         (frame.width, frame.color_type),
         (frame.height, png::ColorType::Rgba)
      );
      let pixels = buffer.as_chunks::<4>().0.to_vec();
      (frame.width, pixels)
   }

   #[test]
   fn refuses_what_it_cannot_draw() {
      let wide = png(MAX_SIDE + 1, 1, |_, _| [0; 4]);
      assert!(matches!(Icon::from_png(wide), Err(Error::Icon(_))));
      assert!(matches!(
         Icon::from_png(b"GIF89a".to_vec()),
         Err(Error::Icon(_))
      ));
   }

   #[test]
   fn draws_each_shape_at_its_size() {
      const BLUE: [u8; 4] = [0, 0, 255, 255];
      // 300x200 crops to x 50..250.
      let icon = Icon::from_png(png(300, 200, |x, y| {
         if (50..250).contains(&x) && !(x < 150 && y < 100) {
            BLUE
         } else {
            [0; 4]
         }
      }))
      .unwrap();

      let (side, square) = decode(&icon.render(Shape::Square, 144).unwrap());
      assert_eq!(side, 144);
      assert_eq!(square[0][3], 0);
      assert_eq!([square[143], square[144 * 144 - 1]], [BLUE; 2]);

      let (side, round) = decode(&icon.render(Shape::Round, 144).unwrap());
      assert_eq!(side, 144);
      assert_eq!(round[144 * 144 - 1][3], 0);
      assert_eq!(round[100 * 144 + 100], BLUE);

      let (side, foreground) = decode(&icon.render(Shape::Foreground, 324).unwrap());
      assert_eq!(side, 324);
      assert!(foreground.iter().all(|pixel| pixel[3] == 255));
      assert_eq!(foreground[0], [255; 4]);
      assert_eq!(foreground[324 * 324 - 1], BLUE);
   }

   #[test]
   fn reads_gray_and_palette_images() {
      let encode = |color, palette: Option<(Vec<u8>, Vec<u8>)>, data: &[u8]| {
         let mut out = Vec::new();
         let mut encoder = png::Encoder::new(&mut out, 2, 2);
         encoder.set_color(color);
         encoder.set_depth(png::BitDepth::Eight);
         if let Some((palette, transparency)) = palette {
            encoder.set_palette(palette);
            encoder.set_trns(transparency);
         }
         let mut writer = encoder.write_header().unwrap();
         writer.write_image_data(data).unwrap();
         writer.finish().unwrap();
         out
      };

      let gray = Icon::from_png(encode(png::ColorType::Grayscale, None, &[200; 4])).unwrap();
      let (_, pixels) = decode(&gray.render(Shape::Square, 48).unwrap());
      assert!(pixels.iter().all(|&pixel| pixel == [200, 200, 200, 255]));

      // Index 0 is clear red, index 1 opaque blue.
      let palette = Some((vec![255, 0, 0, 0, 0, 255], vec![0, 255]));
      let indexed = encode(png::ColorType::Indexed, palette, &[0, 1, 1, 0]);
      let (_, pixels) = decode(
         &Icon::from_png(indexed)
            .unwrap()
            .render(Shape::Square, 48)
            .unwrap(),
      );
      assert_eq!(pixels[0][3], 0);
      assert_eq!(pixels[47], [0, 0, 255, 255]);
   }
}
