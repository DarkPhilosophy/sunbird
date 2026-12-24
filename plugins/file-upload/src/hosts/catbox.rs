//! Catbox and Litterbox, its sibling for files that go away. Neither needs an
//! account, and both take a file in one request.

use super::{
   Uploaded,
   failed,
   plain_link,
   previewed,
   send,
};
use crate::{
   Host,
   job::Job,
   sunbird::plugin::{
      host::now,
      http::{
         BodyPart,
         FileRange,
         Method,
         Request,
      },
   },
};

pub const LARGEST: u64 = 200_000_000;
pub const LARGEST_TEMPORARY: u64 = 1_000_000_000;
const LARGEST_GIF: u64 = 20_000_000;

/// The file types their FAQs say they take from nobody.
pub fn refuses(host: Host, name: &str) -> Option<String> {
   let kind = name.rsplit_once('.')?.1.to_ascii_lowercase();
   let refused = matches!(kind.as_str(), "exe" | "scr" | "cpl" | "jar") || kind.starts_with("doc");
   refused.then(|| format!("{} takes no .{kind} files", host.name()))
}

/// Catbox alone takes no GIF past 20 MB.
pub fn refuses_gif(name: &str, size: u64) -> Option<String> {
   let gif = name.to_ascii_lowercase().ends_with(".gif") && size > LARGEST_GIF;
   gif.then(|| {
      format!(
         "Catbox takes GIFs of {} at most",
         crate::job::size(LARGEST_GIF)
      )
   })
}

/// Uploads the job's file for good, until nobody opened it for two years.
pub async fn upload(job: &Job) -> Result<Uploaded, String> {
   let url = post(
      job,
      "https://catbox.moe/user/api.php",
      "https://files.catbox.moe/",
      &[("reqtype", "fileupload")],
   )
   .await?;
   Ok(Uploaded {
      url,
      // Discord draws no preview for these links, unlike Litterbox's, so a
      // hidden one would leave the message empty.
      previews: false,
      once: false,
   })
}

/// Uploads the job's file for `time`, like `24h`.
pub async fn upload_for(job: &Job, time: &str) -> Result<Uploaded, String> {
   let url = post(
      job,
      "https://litterbox.catbox.moe/resources/internals/api.php",
      "https://litter.catbox.moe/",
      &[("reqtype", "fileupload"), ("time", time)],
   )
   .await?;
   Ok(Uploaded {
      url,
      previews: previewed(&job.name),
      once: false,
   })
}

/// Posts `fields` and the job's file to `api` as a form, and returns the link
/// it answers with, which starts with `files`.
async fn post(
   job: &Job,
   api: &str,
   files: &str,
   fields: &[(&str, &str)],
) -> Result<String, String> {
   let step = "upload a file";
   // Nobody picks what is in the file to end the part early: that takes the
   // moment of the upload.
   let boundary = format!("sunbird-{:016x}", now().wrapping_mul(0x9E37_79B9_7F4A_7C15));
   let mut head = String::new();
   for (name, value) in fields {
      head += &format!(
         "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
      );
   }
   head += &format!(
      "--{boundary}\r\nContent-Disposition: form-data; name=\"fileToUpload\"; \
       filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
      job.name
   );
   let body = vec![
      BodyPart::Bytes(head.into_bytes()),
      BodyPart::File(FileRange {
         offset: 0,
         length: job.size,
      }),
      BodyPart::Bytes(format!("\r\n--{boundary}--\r\n").into_bytes()),
   ];
   let request = Request {
      method:  Method::Post,
      url:     api.to_owned(),
      headers: vec![
         (
            "Content-Type".to_owned(),
            format!("multipart/form-data; boundary={boundary}"),
         ),
         // They hang up on a client that names itself nowhere.
         ("User-Agent".to_owned(), "Sunbird".to_owned()),
      ],
      body:    None,
   };
   job.sends_from(0);
   let host = job.host.name();
   // Never sent twice: it may have the file even when its answer got lost.
   let answer = send(job.host, step, request, &job.file, body).await?;
   if !(200..300).contains(&answer.status) {
      failed(step, &format!("status {}", answer.status));
      return Err(format!(
         "{host} didn't take the file: status {}",
         answer.status
      ));
   }
   let answer = String::from_utf8_lossy(&answer.body);
   // Their refusals are plain text too, with the same status.
   plain_link(answer.trim_end_matches(['\r', '\n']), files).ok_or_else(|| {
      failed(step, "an answer without a link");
      format!("{host} didn't take the file")
   })
}
