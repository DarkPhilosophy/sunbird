use phoenix_runtime::{
   CommandOutcome,
   MountSlot,
};
use plugin_harness::{
   Api,
   App,
   Channel,
   HeldKeys,
   Host,
   Message,
   RawRequest,
   scenario,
};
use serde_json::json;

const START: &str = "https://poo.wang/api/upload/session";
const PART: &str = "https://poo.wang/api/upload/session/part";
const FINISH: &str = "https://poo.wang/api/upload/session/complete";
const LINK: &str = "https://poo.wang/f/1a2b3c4d5";
/// [`LINK`] behind a label Discord draws nothing for.
const HIDDEN: &str = "[\u{2065}](https://poo.wang/f/1a2b3c4d5)";
const CATBOX: &str = "https://catbox.moe/user/api.php";
const LITTERBOX: &str = "https://litterbox.catbox.moe/resources/internals/api.php";
const SENT: &str = "Sent, and the link is in your clipboard";

/// Has poo.wang take a file in parts of four bytes and say it is at `link`.
fn taking(app: &App, link: &str) {
   app.web(START, 200, &json!({"token": "signed", "partSize": 4}));
   app.web(PART, 200, &json!({"success": true, "receipt": "kept"}));
   app.web(
      FINISH,
      200,
      &json!({"success": true, "files": [{"id": "1a2b3c4d5", "url": link}]}),
   );
}

/// An open channel where Discord takes `content` as a message.
fn posting(app: &App, content: &str) -> Channel {
   let channel = app.server().channel().open();
   app.reply(message(channel, content), 200);
   channel
}

fn message(channel: Channel, content: &str) -> Api {
   Api::SendMessage {
      channel: channel.id(),
      content: content.to_owned(),
   }
}

/// `/upload` with ten bytes called `name` picked in the dialog.
fn upload(app: &App, name: &str, typed: &str) {
   app.pick_file(name, b"0123456789");
   assert_eq!(app.command("upload", typed), CommandOutcome::Nothing);
}

/// Each request's method and where it went.
fn sent(app: &App) -> Vec<(String, String)> {
   app.raw_requests()
      .into_iter()
      .map(|request| (request.method, request.url))
      .collect()
}

fn body(request: &RawRequest) -> serde_json::Value {
   serde_json::from_slice(&request.body).expect("the request is JSON")
}

scenario!(sends_the_link_of_a_file_it_uploads_in_parts, |app| {
   let channel = posting(app, HIDDEN);
   taking(app, LINK);

   upload(app, "photo.png", "");

   assert_eq!(app.toasts(), [SENT]);
   assert_eq!(app.copied(), [LINK]);
   assert_eq!(app.requests(), [message(channel, HIDDEN)]);
   let bars = app.bars();
   assert_eq!(bars.first(), Some(&Some(0.0)));
   assert!(bars.contains(&Some(1.0)));
   assert_eq!(bars.last(), Some(&None));
   let requests = app.raw_requests();
   let [start, first, second, third, finish, _] = &requests[..] else {
      panic!("not an upload and a message: {:?}", sent(app));
   };
   let json_type = ("Content-Type".to_owned(), "application/json".to_owned());
   let native = ("X-Poo-Upload-Client".to_owned(), "native".to_owned());
   assert_eq!(
      (start.url.as_str(), &start.headers),
      (START, &vec![json_type.clone(), native])
   );
   assert_eq!(
      body(start),
      json!({
         "name": "photo.png",
         "type": "image/png",
         "size": 10,
         "burnMode": "Burn after 24 hours",
      })
   );
   let parts = [first, second, third].map(|part| (part.url.clone(), part.body.clone()));
   assert_eq!(parts, [
      (format!("{PART}?index=0"), b"0123".to_vec()),
      (format!("{PART}?index=1"), b"4567".to_vec()),
      (format!("{PART}?index=2"), b"89".to_vec()),
   ]);
   assert_eq!(
      (finish.url.as_str(), &finish.headers),
      (FINISH, &vec![json_type])
   );
   assert_eq!(
      body(finish),
      json!({"token": "signed", "receipts": ["kept", "kept", "kept"]})
   );
});

scenario!(uploads_to_the_host_the_command_names, |app| {
   let channel = posting(app, "https://files.catbox.moe/a1b2c3.png");
   app.web_text(CATBOX, 200, "https://files.catbox.moe/a1b2c3.png\n");

   // Discord draws no preview for its links, so the link shows.
   upload(app, "photo.png", "catbox");

   assert_eq!(app.requests(), [message(
      channel,
      "https://files.catbox.moe/a1b2c3.png"
   )]);
   let requests = app.raw_requests();
   let form = String::from_utf8_lossy(&requests[0].body);
   let boundary = requests[0]
      .headers
      .iter()
      .find_map(|(_, value)| value.strip_prefix("multipart/form-data; boundary="))
      .expect("a form");
   assert_eq!(
      form,
      format!(
         "--{boundary}\r\nContent-Disposition: form-data; \
          name=\"reqtype\"\r\n\r\nfileupload\r\n--{boundary}\r\nContent-Disposition: form-data; \
          name=\"fileToUpload\"; filename=\"photo.png\"\r\nContent-Type: \
          application/octet-stream\r\n\r\n0123456789\r\n--{boundary}--\r\n"
      )
   );
});

scenario!(has_litterbox_keep_a_file_as_long_as_asked, |app| {
   let link = "https://litter.catbox.moe/a1b2c3.zip";
   let channel = posting(app, link);
   app.web_text(LITTERBOX, 200, link);
   app.setting("host").pick("litterbox");
   app.setting("keepBig").pick("72h");

   upload(app, "photos.zip", "");

   assert_eq!(app.requests(), [message(channel, link)]);
   let form = String::from_utf8_lossy(&app.raw_requests()[0].body).into_owned();
   assert!(form.contains("name=\"time\"\r\n\r\n72h\r\n"));

   // Discord draws its pictures, so the link hides.
   let picture = "https://litter.catbox.moe/a1b2c3.png";
   let hidden = format!("[\u{2065}]({picture})");
   app.reply(message(channel, &hidden), 200);
   app.web_text(LITTERBOX, 200, picture);
   upload(app, "photo.png", "");
   assert_eq!(app.requests().last(), Some(&message(channel, &hidden)));
});

scenario!(tells_in_the_chat_what_failed_and_tries_again, |app| {
   posting(app, HIDDEN);
   app.web(START, 415, &json!({"error": "Blocked file type."}));

   upload(app, "photo.png", "");

   let told = app.added().expect("the failure is in the chat");
   assert!(
      told
         .content()
         .contains("failed, nothing was sent.**")
   );
   assert!(told.content().contains("Blocked file type."));
   assert_eq!(app.bars().last(), Some(&None));
   assert!(app.requests().is_empty());

   // Clicks stay Discord's, but for the "Retry" beside its "Dismiss message".
   let id = told.id();
   assert!(!app.click(&Message::new(900).saying("hi"), HeldKeys::default()));
   assert!(!app.click(&Message::new(id), HeldKeys::default()));
   taking(app, LINK);
   assert!(app.click_on(&Message::new(id), HeldKeys::default(), Some(id)));

   assert_eq!(app.toasts(), [SENT]);
   assert_eq!(app.requests().len(), 1);
   assert!(!app.click(&Message::new(id), HeldKeys::default()));
});

scenario!(goes_on_when_a_part_gets_through_later, |app| {
   posting(app, HIDDEN);
   taking(app, LINK);
   app.web(PART, 503, &json!({"error": "busy"}));

   upload(app, "photo.png", "");
   taking(app, LINK);
   app.wait_until("the message", |app| app.toasts() == [SENT]);

   let parts = sent(app)
      .iter()
      .filter(|(method, _)| method == "PUT")
      .count();
   assert_eq!(parts, 4);
});

scenario!(sends_no_link_to_another_site, |app| {
   let _ = app.server().channel().open();
   for link in [
      "https://poo.wang.evil.example/f/1a2b3c4d5",
      "https://poo.wang/f/..",
      "https://poo.wang/f/1a2b?to=evil.example",
   ] {
      taking(app, link);
      upload(app, "photo.png", "");
      let told = app.added().expect("the failure is in the chat");
      assert!(
         told.content().contains("answered with something else"),
         "{link}"
      );
   }
   assert!(app.requests().is_empty());
   assert!(app.copied().is_empty());
});

scenario!(says_which_host_takes_what_the_other_does_not, |app| {
   let _ = app.server().channel().open();
   upload(app, "setup.exe", "catbox");
   assert_eq!(app.toasts(), [
      "Catbox takes no .exe files. poo.wang would take it, with /upload host"
   ]);
   assert!(sent(app).is_empty());
});

scenario!(uploads_nothing_when_no_file_is_picked, |app| {
   let _ = app.server().channel().open();
   assert_eq!(app.command("upload", ""), CommandOutcome::Nothing);
   assert!(app.toasts().is_empty());
   assert!(sent(app).is_empty());
});

scenario!(hides_the_file_name_when_asked, |app| {
   posting(app, HIDDEN);
   taking(app, LINK);
   app.setting("randomName").switch(true);

   upload(app, "me at home.tar.gz", "");

   let start = body(&app.raw_requests()[0]);
   let name = start["name"].as_str().expect("a name");
   let random = name.strip_suffix(".tar.gz").expect("its ending");
   assert_eq!(random.len(), 12);
   assert!(random.bytes().all(|byte| byte.is_ascii_alphanumeric()));
});

scenario!(leaves_a_file_for_one_opening_without_a_preview, |app| {
   posting(app, "<https://poo.wang/f/1a2b3c4d5>");
   taking(app, LINK);
   app.setting("keep").pick("Burn after first read");

   upload(app, "photo.png", "");

   assert_eq!(app.toasts(), [SENT]);
   assert_eq!(
      body(&app.raw_requests()[0])["burnMode"],
      "Burn after first read"
   );
});

scenario!(hands_over_a_link_discord_does_not_take, |app| {
   let channel = app.server().channel().open();
   app.reply(message(channel, HIDDEN), 403);
   taking(app, LINK);

   upload(app, "photo.png", "");

   assert_eq!(app.copied(), [LINK]);
   let toasts = app.toasts();
   assert!(toasts[0].starts_with("Discord didn't take it"));
   assert!(toasts[0].ends_with("so the link is in your clipboard"));
});

scenario!(shows_where_the_setting_says, |app| {
   let channel = posting(app, HIDDEN);
   if matches!(app.host(), Host::Macos) {
      // No `+` menu takes the row here, so the chat bar has the button.
      assert!(app.attach_actions().is_empty());
      assert!(app.has_button(MountSlot::ComposerActions));
   } else {
      assert!(!app.has_button(MountSlot::ComposerActions));
      taking(app, LINK);
      app.pick_file("photo.png", b"0123456789");
      app.attach_actions()[0].press(channel);
      assert_eq!(app.toasts(), [SENT]);
   }

   app.setting("shown").pick("command");
   assert!(app.attach_actions().is_empty());
   assert!(!app.has_button(MountSlot::ComposerActions));

   app.setting("shown").pick("bar");
   assert!(app.attach_actions().is_empty());
   let before = app.requests().len();
   taking(app, LINK);
   app.pick_file("photo.png", b"0123456789");
   app.button(MountSlot::ComposerActions).press();
   assert_eq!(app.requests().len(), before + 1);
});
