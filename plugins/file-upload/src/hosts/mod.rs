//! The sites files go to. A new one is a module with an `upload`, a [`Host`]
//! and a line in each function below.

mod catbox;
mod poo_wang;

use crate::{
   Host,
   Options,
   job::Job,
   sunbird::plugin::{
      commands::PickedFile,
      http::{
         BodyPart,
         FetchError,
         Request,
         Response,
         send_file,
      },
      log::{
         Level,
         write as log_write,
      },
   },
};

/// A file that is on a host.
pub struct Uploaded {
   pub url:      String,
   /// Discord shows a picture or a player for the link.
   pub previews: bool,
   /// Opening the link once takes the file down.
   pub once:     bool,
}

impl Host {
   pub const ALL: [Self; 3] = [Self::PooWang, Self::Litterbox, Self::Catbox];

   pub const fn name(self) -> &'static str {
      match self {
         Self::PooWang => "poo.wang",
         Self::Litterbox => "Litterbox",
         Self::Catbox => "Catbox",
      }
   }

   /// The most bytes it takes in a file.
   const fn largest(self) -> u64 {
      match self {
         Self::PooWang => poo_wang::LARGEST,
         Self::Litterbox => catbox::LARGEST_TEMPORARY,
         Self::Catbox => catbox::LARGEST,
      }
   }

   /// Why it would refuse a file, known without asking it.
   pub fn refuses(self, name: &str, size: u64) -> Option<String> {
      if size == 0 {
         return Some("The file is empty".to_owned());
      }
      if size > self.largest() {
         return Some(format!(
            "{} takes {} at most",
            self.name(),
            crate::job::size(self.largest())
         ));
      }
      match self {
         Self::PooWang => None,
         Self::Litterbox => catbox::refuses(self, name),
         Self::Catbox => catbox::refuses(self, name).or_else(|| catbox::refuses_gif(name, size)),
      }
   }

   /// Uploads the job's file, else says what to tell the user.
   pub async fn upload(self, job: &Job, options: &Options) -> Result<Uploaded, String> {
      match self {
         Self::PooWang => poo_wang::upload(job, options).await,
         Self::Litterbox => catbox::upload_for(job, options.keep_big.as_str()).await,
         Self::Catbox => catbox::upload(job).await,
      }
   }
}

/// The types Discord shows a picture or a player for under a message, by how
/// the name ends.
fn previewed(name: &str) -> bool {
   let kind = name
      .rsplit_once('.')
      .map(|(_, kind)| kind.to_ascii_lowercase());
   kind.is_some_and(|kind| {
      [
         "avif", "gif", "jpeg", "jpg", "m4v", "mov", "mp4", "png", "webm", "webp",
      ]
      .contains(&kind.as_str())
   })
}

/// `url` when it is `start` and one plain name after it. It goes into a message
/// as it is, so nothing else does.
fn plain_link(url: &str, start: &str) -> Option<String> {
   let name = url.strip_prefix(start)?;
   let plain = name.starts_with(|first: char| first.is_ascii_alphanumeric())
      && name
         .bytes()
         .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte));
   plain.then(|| url.to_owned())
}

/// Logs that `step` failed. `what` must not quote a request or an answer: the
/// log holds no names or links.
pub fn failed(step: &str, what: &str) {
   log_write(Level::Warn, &format!("could not {step}: {what}"));
}

/// `host`'s answer to `request` with `body` read from `file`, else that none
/// came. No redirect is followed, which would hand the file to another site.
async fn send(
   host: Host,
   step: &str,
   request: Request,
   file: &PickedFile,
   body: Vec<BodyPart>,
) -> Result<Response, String> {
   send_file(request, file, body)
      .await
      .map_err(|err| no_answer(host, step, &err))
}

/// What to tell the user when `host` never answered.
fn no_answer(host: Host, step: &str, err: &FetchError) -> String {
   failed(step, match err {
      FetchError::TooLarge => "an answer too large",
      _ => "no answer",
   });
   format!("Couldn't reach {}", host.name())
}
