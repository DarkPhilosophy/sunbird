//! Files the user picks for a plugin. Only this host holds paths and open
//! files, and it closes a file once the call that asked for it is over, so no
//! plugin can come back to one later.

use std::{
   collections::VecDeque,
   fs::File,
   io::{
      self,
      Cursor,
      Read,
   },
   path::Path,
   sync::{
      Arc,
      Mutex,
   },
};

use wasmtime::component::{
   Accessor,
   HasSelf,
   Resource,
   TaskGroupHook,
   TaskGroupId,
};

use super::{
   Guest,
   bindings::sunbird::plugin::{
      commands,
      http::BodyPart,
   },
   imports::owner,
   lock,
   session::off_thread,
};
use crate::UiRefusal;

/// The most of a file one read puts into a guest's memory, which never shrinks.
const CHUNK: u32 = 1 << 20;

pub struct PickedFile(Arc<Picked>);

struct Picked {
   name: String,
   size: u64,
   /// None once closed.
   file: Mutex<Option<Arc<File>>>,
}

impl Picked {
   fn open(path: &Path) -> io::Result<Self> {
      // Opening a pipe would wait for its writer.
      let meta = path.metadata()?;
      if !meta.is_file() {
         return Err(io::Error::other("not a regular file"));
      }
      Ok(Self {
         name: path
            .file_name()
            .map_or_default(|name| name.to_string_lossy().into_owned()),
         size: meta.len(),
         file: Mutex::new(Some(Arc::new(File::open(path)?))),
      })
   }

   /// Never waits for a read in progress. The next one fails.
   fn close(&self) {
      lock(&self.file).take();
   }

   /// Reads at `offset`, sharing no position with other readers.
   fn read_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
      #[cfg(unix)] use std::os::unix::fs::FileExt as _;
      #[cfg(windows)] use std::os::windows::fs::FileExt as _;

      let file = lock(&self.file)
         .clone()
         .ok_or_else(|| io::Error::other("the file is closed"))?;
      #[cfg(unix)]
      return file.read_at(buffer, offset);
      #[cfg(windows)]
      return file.seek_read(buffer, offset);
   }
}

/// What is left to read of a range of a picked file.
struct Range {
   file: Arc<Picked>,
   at:   u64,
   left: u64,
}

impl Read for Range {
   fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
      let most = usize::try_from(self.left).map_or(buffer.len(), |left| left.min(buffer.len()));
      let read = self.file.read_at(&mut buffer[..most], self.at)?;
      self.at += read as u64;
      self.left -= read as u64;
      Ok(read)
   }
}

/// The body of a `send-file`, read as it goes out.
pub struct Body {
   parts:   VecDeque<Part>,
   pub len: u64,
}

enum Part {
   Bytes(Cursor<Vec<u8>>),
   File(Range),
}

impl Read for Body {
   fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
      if buffer.is_empty() {
         return Ok(0);
      }
      while let Some(part) = self.parts.front_mut() {
         let read = match part {
            Part::Bytes(bytes) => bytes.read(buffer)?,
            Part::File(range) => {
               match range.read(buffer)? {
                  // It got shorter since, and the server waits for all of it.
                  0 if range.left > 0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                  read => read,
               }
            },
         };
         if read > 0 {
            return Ok(read);
         }
         self.parts.pop_front();
      }
      Ok(0)
   }
}

impl PickedFile {
   /// `parts` as one body, unless one lies outside the file.
   pub fn body(&self, parts: Vec<BodyPart>) -> Option<Body> {
      let mut len = 0u64;
      let parts = parts
         .into_iter()
         .map(|part| {
            let (part, size) = match part {
               BodyPart::Bytes(bytes) => {
                  let size = bytes.len() as u64;
                  (Part::Bytes(Cursor::new(bytes)), size)
               },
               BodyPart::File(range) => {
                  if range.offset.checked_add(range.length)? > self.0.size {
                     return None;
                  }
                  let part = Range {
                     file: Arc::clone(&self.0),
                     at:   range.offset,
                     left: range.length,
                  };
                  (Part::File(part), range.length)
               },
            };
            len = len.checked_add(size)?;
            Some(part)
         })
         .collect::<Option<_>>()?;
      Some(Body { parts, len })
   }
}

/// Which call into a plugin runs, and the files picked in each that isn't over.
#[derive(Clone, Default)]
pub struct Calls(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
   running: Option<TaskGroupId>,
   picked:  Vec<(TaskGroupId, Arc<Picked>)>,
}

impl TaskGroupHook for Calls {
   fn handle_start(&mut self, _call: TaskGroupId) -> wasmtime::Result<()> {
      Ok(())
   }

   fn handle_enter(&mut self, call: TaskGroupId) -> wasmtime::Result<()> {
      lock(&self.0).running = Some(call);
      Ok(())
   }

   fn handle_exit(&mut self, _call: TaskGroupId) -> wasmtime::Result<()> {
      lock(&self.0).running = None;
      Ok(())
   }

   /// Also runs for every call left when the store goes, as when the plugin
   /// traps or is turned off, which ends its uploads.
   fn handle_finish(&mut self, call: TaskGroupId) -> wasmtime::Result<()> {
      lock(&self.0).picked.retain(|(asked, file)| {
         if *asked == call {
            file.close();
         }
         *asked != call
      });
      Ok(())
   }
}

impl<T: Send> commands::HostWithStore<T> for HasSelf<Guest> {
   async fn pick_file(
      accessor: &Accessor<T, Self>,
   ) -> Result<Option<Resource<PickedFile>>, String> {
      let (calls, call) = accessor.with(|mut access| {
         let guest = access.get();
         let running = lock(&guest.picked.0).running;
         (guest.picked.clone(), running.filter(|_| !guest.blocking))
      });
      let call = call.ok_or("Discord waits for this handler, so it can't ask for a file")?;
      let platform = crate::platform().ok_or("Sunbird has not started")?;
      let plugin = owner(accessor);
      let title = format!("Choose a File for {}", plugin.name);
      let picked = off_thread(&plugin, move || {
         let path = platform.open_path(&title).map_err(|refusal| {
            match refusal {
               UiRefusal::NotOnThisPlatform => "not on this platform",
               UiRefusal::NotFoundInThisBuild | UiRefusal::Failed => "no file dialog opened",
            }
            .to_owned()
         })?;
         path
            .map(|path| Picked::open(&path).map_err(|err| err.to_string()))
            .transpose()
      })
      .await
      .ok_or("no thread for the file dialog")??;
      let Some(picked) = picked.map(Arc::new) else {
         return Ok(None);
      };
      lock(&calls.0).picked.push((call, Arc::clone(&picked)));
      accessor
         .with(|mut access| access.get().table.push(PickedFile(picked)))
         .map(Some)
         .map_err(|err| err.to_string())
   }
}

impl commands::HostPickedFile for Guest {
   fn name(&mut self, file: Resource<PickedFile>) -> String {
      self
         .table
         .get(&file)
         .map_or_default(|file| file.0.name.clone())
   }

   fn size(&mut self, file: Resource<PickedFile>) -> u64 {
      self.table.get(&file).map_or_default(|file| file.0.size)
   }

   fn drop(&mut self, file: Resource<PickedFile>) -> wasmtime::Result<()> {
      self.table.delete(file)?.0.close();
      Ok(())
   }
}

impl<T: Send> commands::HostPickedFileWithStore<T> for HasSelf<Guest> {
   async fn read(
      accessor: &Accessor<T, Self>,
      file: Resource<PickedFile>,
      offset: u64,
      length: u32,
   ) -> Result<Vec<u8>, String> {
      let file = accessor
         .with(|mut access| {
            access
               .get()
               .table
               .get(&file)
               .map(|file| Arc::clone(&file.0))
         })
         .map_err(|err| err.to_string())?;
      off_thread(&owner(accessor), move || {
         let mut range = Range {
            file,
            at: offset,
            left: u64::from(length.min(CHUNK)),
         };
         let mut bytes = Vec::with_capacity(length.min(CHUNK) as usize);
         range.read_to_end(&mut bytes).map(|_| bytes)
      })
      .await
      .ok_or("no thread to read the file on")?
      .map_err(|err| err.to_string())
   }
}

#[cfg(test)]
mod tests {
   use super::*;
   use crate::wasm::bindings::sunbird::plugin::http::FileRange;

   #[test]
   fn a_body_ends_early_only_with_an_error() {
      let path = std::env::temp_dir().join(format!("sunbird-picked-{}", std::process::id()));
      std::fs::write(&path, b"0123456789").unwrap();
      let file = PickedFile(Arc::new(Picked::open(&path).unwrap()));
      let range = |offset, length| BodyPart::File(FileRange { offset, length });
      assert!(file.body(vec![range(8, 3)]).is_none());
      assert!(file.body(vec![range(u64::MAX, 2)]).is_none());

      let parts = || vec![range(0, 4), BodyPart::Bytes(b"-tag-".to_vec()), range(7, 3)];
      let mut body = file.body(parts()).unwrap();
      let mut sent = Vec::new();
      body.read_to_end(&mut sent).unwrap();
      assert_eq!(sent, b"0123-tag-789");
      assert_eq!(body.len, 12);

      // Closing stops an upload under way.
      let mut body = file.body(parts()).unwrap();
      body.read_exact(&mut [0; 2]).unwrap();
      file.0.close();
      assert!(body.read(&mut [0; 2]).is_err());

      let file = PickedFile(Arc::new(Picked::open(&path).unwrap()));
      let mut body = file.body(parts()).unwrap();
      std::fs::write(&path, b"01234567").unwrap();
      let err = body.read_to_end(&mut Vec::new()).unwrap_err();
      assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
      std::fs::remove_file(&path).unwrap();
   }
}
