//! Keep the compressed ZIP in memory. Entry names never become disk paths.

use std::{
   collections::HashMap,
   fs::File,
   io::{
      Cursor,
      Read as _,
   },
   sync::Arc,
};

use base64::{
   Engine as _,
   engine::general_purpose::STANDARD,
};
use zip::ZipArchive;

const MAX_FILE: u64 = 64 << 20;
const MAX_ENTRY: u64 = 1 << 20;
const BROKEN: &str = "Could not read the emoji ZIP";

pub struct Pack {
   zip:      ZipArchive<Cursor<Arc<[u8]>>>,
   pictures: HashMap<String, (usize, bool)>,
}

// A character string makes hex case, separator and leading zeroes immaterial.
// Packs differ on whether they keep the emoji presentation selector.
fn key(stem: &str) -> Option<String> {
   if stem.len() > 128 {
      return None;
   }
   let mut key = String::new();
   for part in stem
      .strip_prefix("emoji_u")
      .unwrap_or(stem)
      .split(['-', '_'])
   {
      if part.len() > 6 || !part.bytes().all(|b| b.is_ascii_hexdigit()) {
         return None;
      }
      let c = char::from_u32(u32::from_str_radix(part, 16).ok()?)?;
      if c != '\u{fe0f}' {
         key.push(c);
      }
   }
   (!key.is_empty()).then_some(key)
}

/// Whether every chunk is there and undamaged, with picture data and an end.
fn whole_png(png: &[u8]) -> bool {
   let mut rest = &png[8..];
   let mut drawn = false;
   while let Some((head, tail)) = rest.split_first_chunk::<4>() {
      let len = u32::from_be_bytes(*head) as usize;
      // The type and the data, which the checksum after them covers.
      let Some((chunk, tail)) = len
         .checked_add(4)
         .and_then(|len| tail.split_at_checked(len))
      else {
         return false;
      };
      let Some((sum, tail)) = tail.split_first_chunk::<4>() else {
         return false;
      };
      if crc32fast::hash(chunk) != u32::from_be_bytes(*sum) {
         return false;
      }
      match &chunk[..4] {
         b"IDAT" => drawn |= len > 0,
         b"IEND" => return drawn,
         _ => {},
      }
      rest = tail;
   }
   false
}

impl Pack {
   pub fn read(file: File, names: &[String]) -> Result<Self, String> {
      let mut bytes = Vec::new();
      file
         .take(MAX_FILE + 1)
         .read_to_end(&mut bytes)
         .map_err(|_| BROKEN)?;
      if bytes.len() as u64 > MAX_FILE {
         return Err("The emoji ZIP exceeds 64 MiB".into());
      }
      Self::open(bytes.into(), names)
   }

   fn open(bytes: Arc<[u8]>, names: &[String]) -> Result<Self, String> {
      let zip = ZipArchive::new(Cursor::new(bytes)).map_err(|_| BROKEN)?;
      if zip.len() > 16_384 {
         return Err("The ZIP has more than 16384 entries".into());
      }
      if zip.has_duplicate_names() {
         return Err("The ZIP contains a file name twice".into());
      }
      let mut entries = HashMap::new();
      for i in 0..zip.len() {
         let entry = zip.by_index_data(i).map_err(|_| BROKEN)?;
         if entry.size() > MAX_ENTRY {
            return Err("A ZIP entry exceeds 1 MiB".into());
         }
         if entry.is_dir() || entry.is_symlink() || entry.size() == 0 {
            continue;
         }
         let path = entry.name().map_err(|_| BROKEN)?;
         let Some((stem, ext)) = path
            .rsplit(['/', '\\'])
            .next()
            .and_then(|s| s.rsplit_once('.'))
         else {
            continue;
         };
         let png = ext.eq_ignore_ascii_case("png");
         if !png && !ext.eq_ignore_ascii_case("svg") {
            continue;
         }
         if let Some(name) = key(stem)
            && entries.insert(name, (i, png)).is_some()
         {
            return Err("The ZIP has two pictures for the same emoji".into());
         }
      }
      // Match once against Discord's own list, so an unrelated ZIP of images
      // cannot turn the picker sheets off and the draw path needs no parsing.
      let pictures = names
         .iter()
         .filter_map(|name| Some((name.clone(), *entries.get(&key(name)?)?)))
         .collect::<HashMap<_, _>>();
      if pictures.is_empty() {
         return Err(
            "No standard emoji found. Use names like 1f600.svg or emoji_u1f600.png".into(),
         );
      }
      Ok(Self { zip, pictures })
   }

   pub fn into_bytes(self) -> Arc<[u8]> {
      self.zip.into_inner().into_inner()
   }

   pub fn count(&self) -> u32 {
      u32::try_from(self.pictures.len()).unwrap_or_default()
   }

   pub fn picture(&self, name: &str) -> Option<String> {
      let &(index, png) = self.pictures.get(name)?;
      // Clones share both the bytes and the central directory, but each
      // Discord worker gets an independent cursor.
      let mut zip = self.zip.clone();
      let entry = zip.by_index(index).ok()?;
      let size = usize::try_from(entry.size()).ok()?;
      let mut data = Vec::with_capacity(size);
      entry.take(MAX_ENTRY + 1).read_to_end(&mut data).ok()?;
      if data.len() != size {
         return None;
      }
      if !png {
         let svg = String::from_utf8(data).ok()?;
         // A file cut short would leave a hole where Discord's picture could
         // be.
         let whole = svg.contains("</svg>") || svg.trim_end().ends_with("/>");
         return (svg.contains("<svg") && whole).then_some(svg);
      }
      // Discord expects SVG even when the artwork is a bitmap.
      if !data.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") || !whole_png(&data) {
         return None;
      }
      for offset in [16, 20] {
         let dimension = u32::from_be_bytes(data.get(offset..offset + 4)?.try_into().ok()?);
         if !(1..=1024).contains(&dimension) {
            return None;
         }
      }
      let mut svg = String::from(
         r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36"><image width="36" height="36" href="data:image/png;base64,"#,
      );
      STANDARD.encode_string(data, &mut svg);
      svg.push_str("\"/></svg>");
      Some(svg)
   }
}

#[cfg(test)]
mod tests {
   use std::io::Write as _;

   use zip::{
      ZipWriter,
      write::SimpleFileOptions,
   };

   use super::*;

   fn archive(entries: &[(&str, &[u8])]) -> Arc<[u8]> {
      let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
      for &(name, data) in entries {
         zip.start_file(name, SimpleFileOptions::default()).unwrap();
         zip.write_all(data).unwrap();
      }
      zip.finish().unwrap().into_inner().into()
   }

   #[test]
   fn matches_discord_names_without_losing_tones_or_joiners() {
      let svg = b"<svg/>";
      let zip = archive(&[
         ("folder/1F600.svg", svg),
         ("emoji_u1f468_1f3fd_200d_1f4bb.SVG", svg),
         ("0023-FE0F-20E3.svg", svg),
         ("2764.svg", svg),
      ]);
      let names = [
         "1f600",
         "1f468-1f3fd-200d-1f4bb",
         "23-20e3",
         "2764-fe0f",
         "1f468-200d-1f4bb",
      ]
      .map(str::to_owned);
      let pack = Pack::open(zip, &names).unwrap();
      assert_eq!(pack.count(), 4);
      for name in &names[..4] {
         assert_eq!(pack.picture(name).as_deref(), Some("<svg/>"));
      }
      assert!(pack.picture(&names[4]).is_none());
      for invalid in ["1f600-", "110000", "d800", "fe0f", "+23", "1f600--fe0f"] {
         assert!(key(invalid).is_none());
      }
   }

   fn png(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
      let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
      for (kind, data) in chunks {
         let body = [&kind[..], data].concat();
         png.extend(u32::try_from(data.len()).unwrap().to_be_bytes());
         png.extend(&body);
         png.extend(crc32fast::hash(&body).to_be_bytes());
      }
      png
   }

   #[test]
   fn corrupt_art_falls_back_without_losing_other_entries() {
      let head: (&[u8; 4], &[u8]) = (b"IHDR", b"\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0");
      let good = png(&[head, (b"IDAT", b"pixels"), (b"IEND", b"")]);
      let mut damaged = good.clone();
      let at = damaged
         .windows(6)
         .position(|part| part == b"pixels")
         .unwrap();
      damaged[at] ^= 1;
      let zip = archive(&[
         ("1f600.png", b"not PNG"),
         ("1f601.svg", b"<svg/>"),
         ("1f602.png", &good),
         ("1f603.png", &damaged),
         ("1f604.png", &good[..good.len() - 12]),
         ("1f605.png", &png(&[head, (b"IEND", b"")])),
         ("1f606.svg", b"<svg><path d="),
      ]);
      let names = [
         "1f600", "1f601", "1f602", "1f603", "1f604", "1f605", "1f606",
      ]
      .map(str::to_owned);
      let pack = Pack::open(zip, &names).unwrap();
      let drawn = names.map(|name| pack.picture(&name).is_some());
      assert_eq!(drawn, [false, true, true, false, false, false, false]);
   }

   #[test]
   fn refuses_broken_empty_oversize_and_ambiguous_packs() {
      let names = ["1f600".to_owned()];
      let bad = |zip| Pack::open(zip, &names).err().unwrap();
      assert_eq!(bad(Arc::from(&b"not a ZIP"[..])), BROKEN);
      assert!(bad(archive(&[])).contains("No standard emoji"));
      assert!(bad(archive(&[("face.svg", b"<svg/>")])).contains("No standard emoji"));
      assert!(bad(archive(&[("1f600.png", &vec![0; (1 << 20) + 1])])).contains("1 MiB"));
      // A central directory can advertise a huge entry even in a tiny ZIP.
      let mut huge = archive(&[("1f600.svg", b"a")]).to_vec();
      let offset = huge.windows(4).position(|w| w == b"PK\x01\x02").unwrap() + 24;
      huge[offset..offset + 4].copy_from_slice(&(100_u32 << 20).to_le_bytes());
      assert!(bad(huge.into()).contains("1 MiB"));
      // ZipWriter refuses duplicate names. Give both records the same name
      // after writing, including their central directory entries.
      let mut duplicate = archive(&[("1f600.svg", b"a"), ("1f601.svg", b"b")]).to_vec();
      for i in 0..duplicate.len() - 9 {
         if &duplicate[i..i + 9] == b"1f601.svg" {
            duplicate[i + 4] = b'0';
         }
      }
      assert!(bad(duplicate.into()).contains("twice"));
      let twice = archive(&[("1f600.svg", b"a"), ("other/1F600.png", b"b")]);
      assert!(bad(twice).contains("two pictures"));
   }
}
