use phoenix_runtime::Decoration;
use plugin_harness::{
   App,
   Draft,
   Channel,
   Event,
   HeldKeys,
   Host,
   Message,
   Server,
   scenario,
};
use serde::Serialize;

const TRANSLATE: &str = "https://translate-pa.googleapis.com/v1/translate";
const LANGUAGES: &str = "https://translate-pa.googleapis.com/v1/supportedLanguages";
const KAGI: &str = "https://translate.kagi.com/api/translate";

/// Google's answer to a translation.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Translated {
   translation:     &'static str,
   source_language: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Languages {
   source_languages: [Language; 2],
}

#[derive(Serialize)]
struct Language {
   language: &'static str,
   name:     &'static str,
}

fn google(app: &App, translation: &'static str, source_language: &'static str) {
   app.web(TRANSLATE, 200, &Translated {
      translation,
      source_language,
   });
   app.web(LANGUAGES, 200, &Languages {
      source_languages: [
         Language {
            language: "es",
            name:     "Spanish",
         },
         Language {
            language: "en",
            name:     "English",
         },
      ],
   });
}

/// Kagi's answer to a translation.
#[derive(Serialize)]
struct KagiTranslated {
   translation:       &'static str,
   detected_language: Detected,
}

#[derive(Serialize)]
struct Detected {
   iso:   &'static str,
   label: &'static str,
}

fn kagi(app: &App, status: u16) {
   app.setting("service").pick("kagi");
   app.setting("kagiToken").text("synthetic-token");
   app.web(KAGI, status, &KagiTranslated {
      translation:       "hi there",
      detected_language: Detected {
         iso:   "es",
         label: "Español",
      },
   });
}

fn under(app: &App, message: u64) -> Vec<String> {
   app.decorations(Decoration::MessageContent, message)
      .iter()
      .map(|drawn| drawn.text())
      .collect()
}

/// Checks what tells which version of `message` shows: its mark everywhere,
/// which Android draws with Discord's own icon, and where no mark is drawn
/// the `note` under it too.
fn tells_version(app: &App, message: u64, note: &str) {
   let marks = app.decorations(Decoration::MessageMark, message);
   assert_eq!(marks.len(), 1);
   let drawable = marks[0].icons().any(|icon| {
      icon
         .uri
         .as_deref()
         .is_some_and(|uri| uri.starts_with("res://"))
   });
   assert_eq!(drawable, matches!(app.host(), Host::Android));
   if matches!(app.host(), Host::Ios) {
      assert_eq!(under(app, message), [note]);
   } else {
      assert!(under(app, message).is_empty());
   }
}

/// Shows the other version of `message`: by a click on desktop, and from the
/// message menu on phones, which take no clicks on messages.
fn switch_version(app: &App, id: u64, message: &Message) {
   if matches!(app.host(), Host::Android | Host::Ios) {
      app.action_labeled("Switch original / translation")
         .press(message);
   } else {
      // Only its mark switches: a click on the text is Discord's.
      assert!(!app.click(message, HeldKeys::default()));
      let mark = app.decorations(Decoration::MessageMark, id);
      assert!(app.click_on(message, HeldKeys::default(), Some(mark[0].decorator)));
   }
}

scenario!(shows_only_on_a_message_with_text, |app| {
   let row = app.action();
   assert!(row.shown_on(&Message::new(900).saying("hola")));
   assert!(!row.shown_on(&Message::new(901)));
});

scenario!(draws_the_translation_under_the_message, |app| {
   app.setting("replace").switch(false);
   google(app, "hello", "es");

   app.action().press(&Message::new(900).saying("hola"));

   assert_eq!(under(app, 900), ["hello (Spanish)"]);
});

scenario!(puts_the_translation_in_place_of_the_text, |app| {
   google(app, "hello", "es");
   app.setting("replace").switch(true);

   app.action().press(&Message::new(900).saying("hola"));

   let edited = app.edited().expect("the text is replaced");
   assert_eq!(edited.content(), "hello");
   tells_version(
      app,
      900,
      "Translated from Spanish. Click to show the original",
   );
});

scenario!(a_click_switches_between_original_and_translation, |app| {
   google(app, "hello", "es");
   app.setting("replace").switch(true);
   let message = Message::new(900).saying("hola");
   app.action().press(&message);
   app.edited().expect("the text is replaced");

   switch_version(app, 900, &message);
   let original = app.edited().expect("the original comes back");
   assert_eq!(original.content(), "hola");
   tells_version(app, 900, "Original. Click to show the translation");

   switch_version(app, 900, &message);
   let translated = app.edited().expect("the translation comes back");
   assert_eq!(translated.content(), "hello");
   tells_version(
      app,
      900,
      "Translated from Spanish. Click to show the original",
   );
});

scenario!(changes_only_the_text_of_a_message, |app| {
   google(app, "hello", "es");
   app.setting("replace").switch(true);
   // What a message has besides its text can change after it is translated,
   // like media another plugin hid and shows again: no change names it.
   let message = Message::new(900)
      .in_channel(500)
      .saying("hola")
      .file("cat.png");
   let text_alone = ["channel_id", "content", "id"];

   app.action().press(&message);
   assert_eq!(
      app.edited_keys().expect("the text is replaced"),
      text_alone
   );

   switch_version(app, 900, &message);
   assert_eq!(
      app.edited_keys().expect("the original comes back"),
      text_alone
   );
});

scenario!(the_menu_switches_versions_too, |app| {
   google(app, "hello", "es");
   app.setting("replace").switch(true);
   let message = Message::new(900).saying("hola");
   app.action().press(&message);
   app.edited().expect("the text is replaced");

   app.action_labeled("Switch original / translation")
      .press(&message);

   assert_eq!(
      app.edited().expect("the original comes back").content(),
      "hola"
   );
});

scenario!(translates_into_the_language_picked_in_the_submenu, |app| {
   app.setting("replace").switch(false);
   google(app, "Salut", "en");

   app.action()
      .press_row(1, &Message::new(903).saying("hello"));

   assert_eq!(under(app, 903), ["Salut (English)"]);
});

scenario!(leaves_clicks_on_untranslated_messages_to_discord, |app| {
   assert!(!app.click(&Message::new(901).saying("hi"), HeldKeys::default()));
});

scenario!(says_when_the_message_is_in_the_target_language, |app| {
   google(app, "hello", "en");

   app.action().press(&Message::new(900).saying("hello"));

   assert_eq!(under(app, 900), ["Already in English"]);
});

scenario!(says_when_google_fails, |app| {
   app.web(TRANSLATE, 500, &());

   app.action().press(&Message::new(900).saying("hola"));

   assert_eq!(under(app, 900), ["Translation failed: Google answered 500"]);
});

scenario!(says_already_in_a_regional_variant_of_the_target, |app| {
   google(app, "¡hola!", "es-419");
   app.setting("target").text("es");

   app.action().press(&Message::new(900).saying("hola"));

   assert_eq!(under(app, 900), ["Already in Spanish"]);
});

/// Whether the client has menus on servers and channels; phones list them in
/// the settings instead.
fn has_menus(app: &App) -> bool {
   !matches!(app.host(), Host::Android | Host::Ios)
}

/// Presses `label` in the menu on `channel`, or on a phone edits the
/// Channels setting the way that row does.
fn on_channel(app: &App, label: &str, channel: Channel) {
   if !has_menus(app) {
      let list = if label == STOP { String::new() } else { channel.id().to_string() };
      app.setting("channels").text(&list);
      return;
   }
   let rows = app.channel_actions();
   let row = rows
      .iter()
      .find(|row| row.label() == label)
      .unwrap_or_else(|| panic!("no channel menu row {label}"));
   assert!(row.shown_on(channel), "{label} shows on the channel");
   row.press(channel);
}

/// Presses `label` in the menu on `server`, or on a phone edits the Servers
/// setting the way that row does.
fn on_server(app: &App, label: &str, server: Server) {
   if !has_menus(app) {
      let list = if label == STOP { String::new() } else { server.id().to_string() };
      app.setting("servers").text(&list);
      return;
   }
   let rows = app.server_actions();
   let row = rows
      .iter()
      .find(|row| row.label() == label)
      .unwrap_or_else(|| panic!("no server menu row {label}"));
   assert!(row.shown_on(server), "{label} shows on the server");
   row.press(server);
}

const TRANSLATE_NEW: &str = "Translate new messages";
const STOP: &str = "Stop translating new messages";

scenario!(translates_new_messages_in_channels_picked_from_their_menu, |app| {
   app.setting("replace").switch(false);
   google(app, "hello", "es");
   let server = app.server();
   let picked = server.channel();
   let other = server.channel();
   on_channel(app, TRANSLATE_NEW, picked);

   app.gateway(
      Event::MessageCreate,
      &Message::new(900)
         .in_server(server)
         .in_channel(picked.id())
         .saying("hola"),
   );
   app.gateway(
      Event::MessageCreate,
      &Message::new(901)
         .in_server(server)
         .in_channel(other.id())
         .saying("hola"),
   );

   assert_eq!(under(app, 900), ["hello (Spanish)"]);
   assert_eq!(under(app, 901), Vec::<String>::new());
});

scenario!(translates_new_messages_in_servers_picked_from_their_menu, |app| {
   app.setting("replace").switch(false);
   google(app, "hello", "es");
   let picked = app.server();
   let other = app.server();
   on_server(app, TRANSLATE_NEW, picked);

   app.gateway(
      Event::MessageCreate,
      &Message::new(902)
         .in_server(picked)
         .in_channel(picked.channel().id())
         .saying("hola"),
   );
   app.gateway(
      Event::MessageCreate,
      &Message::new(905)
         .in_server(other)
         .in_channel(other.channel().id())
         .saying("hola"),
   );

   assert_eq!(under(app, 902), ["hello (Spanish)"]);
   assert_eq!(under(app, 905), Vec::<String>::new());
});

scenario!(stops_translating_a_server_taken_off_from_its_menu, |app| {
   app.setting("replace").switch(false);
   google(app, "hello", "es");
   let server = app.server();
   on_server(app, TRANSLATE_NEW, server);
   assert!(
      app.server_actions()
         .iter()
         .all(|row| row.label() != TRANSLATE_NEW || !row.shown_on(server)),
      "a picked server offers only to stop"
   );

   on_server(app, STOP, server);
   app.gateway(
      Event::MessageCreate,
      &Message::new(906)
         .in_server(server)
         .in_channel(server.channel().id())
         .saying("hola"),
   );

   assert_eq!(under(app, 906), Vec::<String>::new());
});

scenario!(stays_quiet_when_a_picked_channel_fails, |app| {
   app.web(TRANSLATE, 500, &());
   let server = app.server();
   let channel = server.channel();
   on_channel(app, TRANSLATE_NEW, channel);

   app.gateway(
      Event::MessageCreate,
      &Message::new(900)
         .in_server(server)
         .in_channel(channel.id())
         .saying("hola"),
   );

   assert_eq!(under(app, 900), Vec::<String>::new());
});

scenario!(translates_through_kagi_with_a_token, |app| {
   app.setting("replace").switch(false);
   kagi(app, 200);

   app.action().press(&Message::new(900).saying("hola"));

   assert_eq!(under(app, 900), ["hi there (Español)"]);
});

scenario!(says_when_kagi_rejects_the_token, |app| {
   kagi(app, 401);

   app.action().press(&Message::new(900).saying("hola"));

   assert_eq!(under(app, 900), [
      "Translation failed: Kagi rejected the session token"
   ]);
});

scenario!(uses_google_once_kagi_runs_out_of_quota, |app| {
   app.setting("replace").switch(false);
   kagi(app, 429);
   google(app, "hello", "es");

   app.action().press(&Message::new(900).saying("hola"));

   assert_eq!(under(app, 900), ["hello (Spanish)"]);
});

scenario!(uses_google_for_kagi_without_a_token, |app| {
   app.setting("replace").switch(false);
   app.setting("service").pick("kagi");
   google(app, "hello", "es");

   app.action().press(&Message::new(900).saying("hola"));

   assert_eq!(under(app, 900), ["hello (Spanish)"]);
});

scenario!(sends_your_message_in_the_picked_language, |app| {
   google(app, "Salut", "en");
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");

   let posted = app
      .post(Draft::new("hello").replying_to(5))
      .expect("the message goes out, held until translated");

   assert_eq!(posted.content(), "Salut");
   assert!(posted.pings_reply());
   assert!(app.requests().is_empty(), "no second message is sent");
});

scenario!(a_preview_shows_your_message_as_it_would_go_out, |app| {
   google(app, "Salut", "en");
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");

   let shown = app.rehearse("hello").expect("a preview of the message");

   assert_eq!(shown, "Salut");
});

scenario!(sends_your_message_translated_in_a_listed_server, |app| {
   google(app, "Salut", "en");
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");
   let server = app.server();
   on_server(app, TRANSLATE_NEW, server);
   let _ = server.channel().open();

   let posted = app.post(Draft::new("hello")).expect("the message goes out");

   assert_eq!(posted.content(), "Salut");
});

scenario!(
   sends_your_message_as_typed_outside_the_listed_places,
   |app| {
      google(app, "Salut", "en");
      app.setting("translateSent").switch(true);
      app.setting("sentTarget").text("ro");
      let listed = app.server();
      on_server(app, TRANSLATE_NEW, listed);
      let _ = app.server().channel().open();

      let posted = app.post(Draft::new("hello")).expect("the message goes out");

      assert_eq!(posted.content(), "hello");
   }
);

scenario!(
   shows_your_message_as_you_typed_it_when_it_comes_back,
   |app| {
      google(app, "Hello", "es");
      app.setting("translateSent").switch(true);
      app.setting("target").text("es");

      let posted = app.post(Draft::new("hola")).expect("the message goes out");
      assert_eq!(posted.content(), "Hello");

      let message = Message::new(950).saying("Hello");
      app.gateway(Event::MessageCreate, &message);

      let shown = app.edited().expect("your message shows as you typed it");
      assert_eq!(shown.content(), "hola");
      tells_version(app, 950, "Sent in English. Click to show it as sent");

      switch_version(app, 950, &message);
      let sent = app.edited().expect("what went out shows");
      assert_eq!(sent.content(), "Hello");
      tells_version(
         app,
         950,
         "As sent in English. Click to show what you wrote",
      );
   }
);

scenario!(
   believes_discord_when_your_message_went_out_as_typed,
   |app| {
      google(app, "Hello", "es");
      app.setting("translateSent").switch(true);
      app.setting("target").text("es");

      // The plugin let it go translated, and it went out as typed all the
      // same, as from a client that cannot hold a request back.
      let posted = app
         .post(Draft::new("hola").nonce(77))
         .expect("the message goes out");
      assert_eq!(posted.content(), "Hello");
      app.gateway(
         Event::MessageCreate,
         &Message::new(952).saying("hola").nonce(77),
      );

      assert!(app.edited().is_none(), "it stays as Discord holds it");
      assert!(
         app.decorations(Decoration::MessageMark, 952).is_empty(),
         "nothing says it went out translated"
      );
      assert!(under(app, 952).is_empty());
   }
);

scenario!(shows_your_edit_as_you_typed_it_when_it_comes_back, |app| {
   google(app, "Hello", "es");
   app.setting("translateSent").switch(true);

   app.post(Draft::new("hola")).expect("the edit goes out");
   app.gateway(Event::MessageUpdate, &Message::new(951).saying("Hello"));

   let shown = app.edited().expect("your edit shows as you typed it");
   assert_eq!(shown.content(), "hola");
});

scenario!(a_rehearsed_message_is_translated_and_not_sent, |app| {
   google(app, "Salut", "en");
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");

   // What a preview asks: the request is held until it is translated, as
   // one that is sent is.
   assert_eq!(app.rehearse("hello").as_deref(), Some("Salut"));
   assert!(app.requests().is_empty());
});

scenario!(sends_a_message_with_files_translated_with_its_files, |app| {
   google(app, "Salut", "en");
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");

   let posted = app
      .post(Draft::new("hello").attachment("a.png"))
      .expect("the message goes out, held until translated");

   assert_eq!(posted.content(), "Salut");
   assert_eq!(posted.attachments(), ["a.png"]);
});

scenario!(sends_files_without_text_as_they_are, |app| {
   google(app, "Salut", "en");
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");

   let posted = app
      .post(Draft::new("").attachment("a.png"))
      .expect("the files go out");

   assert_eq!(posted.content(), "");
   assert_eq!(posted.attachments(), ["a.png"]);
   assert!(app.fetched().is_empty(), "nothing is translated");
});

scenario!(sends_your_message_as_typed_when_translation_fails, |app| {
   app.web(TRANSLATE, 500, &());
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");

   let posted = app
      .post(Draft::new("hello").replying_to(5))
      .expect("the message still goes out");

   assert_eq!(posted.content(), "hello");
   assert!(posted.pings_reply());
});

scenario!(leaves_your_message_alone_when_off, |app| {
   let posted = app.post(Draft::new("hello")).expect("the message goes out");

   assert_eq!(posted.content(), "hello");
});

scenario!(leaves_new_messages_when_kagi_has_no_token, |app| {
   app.setting("service").pick("kagi");
   let server = app.server();
   on_server(app, TRANSLATE_NEW, server);
   google(app, "hello", "es");

   app.gateway(
      Event::MessageCreate,
      &Message::new(903)
         .in_server(server)
         .in_channel(server.channel().id())
         .saying("hola"),
   );

   assert_eq!(under(app, 903), Vec::<String>::new());
});

scenario!(leaves_new_messages_once_kagi_runs_out_of_quota, |app| {
   kagi(app, 429);
   google(app, "hello", "es");
   let server = app.server();
   let channel = server.channel();
   on_channel(app, TRANSLATE_NEW, channel);

   app.gateway(
      Event::MessageCreate,
      &Message::new(904)
         .in_server(server)
         .in_channel(channel.id())
         .saying("hola"),
   );

   assert_eq!(under(app, 904), Vec::<String>::new());
});

scenario!(translates_new_messages_everywhere_with_auto_translate_incoming, |app| {
   app.setting("replace").switch(false);
   google(app, "hello", "es");
   app.setting("everywhere").switch(true);
   let server = app.server();

   app.gateway(
      Event::MessageCreate,
      &Message::new(900).in_channel(7).saying("hola"),
   );
   app.gateway(
      Event::MessageCreate,
      &Message::new(901)
         .in_server(server)
         .in_channel(8)
         .saying("hola"),
   );

   assert_eq!(under(app, 900), ["hello (Spanish)"]);
   assert_eq!(under(app, 901), ["hello (Spanish)"]);
});

scenario!(sends_your_message_translated_in_every_chat_while_none_is_listed, |app| {
   google(app, "Salut", "en");
   app.setting("translateSent").switch(true);
   app.setting("sentTarget").text("ro");

   let posted = app
      .post(Draft::new("hello"))
      .expect("the message goes out, held until translated");

   assert_eq!(posted.content(), "Salut");
});

// The menus and the Channels setting edit one list: a channel picked from its
// menu stops when the setting is cleared, and a typed one shows Stop.
scenario!(menus_and_the_setting_edit_the_same_list, |app| {
   app.setting("replace").switch(false);
   google(app, "hello", "es");
   let server = app.server();
   let menu = server.channel();
   let typed = server.channel();
   on_channel(app, TRANSLATE_NEW, menu);
   app.setting("channels").text(&typed.id().to_string());
   if has_menus(app) {
      assert!(
         app.channel_actions()
            .iter()
            .any(|row| row.label() == STOP && row.shown_on(typed)),
         "a typed channel offers to stop"
      );
   }

   for (id, channel) in [(907, menu), (908, typed)] {
      app.gateway(
         Event::MessageCreate,
         &Message::new(id)
            .in_server(server)
            .in_channel(channel.id())
            .saying("hola"),
      );
   }

   assert_eq!(under(app, 907), Vec::<String>::new(), "the setting replaced the list");
   assert_eq!(under(app, 908), ["hello (Spanish)"]);
});

scenario!(translates_a_message_the_chat_already_showed, |app| {
   if matches!(app.host(), Host::Android | Host::Ios) {
      // Phones read a drawn message from their cache, which is empty here.
      return;
   }
   google(app, "hello", "es");
   app.setting("replace").switch(true);
   app.setting("everywhere").switch(true);
   let message = Message::new(900).in_channel(500).saying("hola");
   app.draw_message(&message);

   // Its mark is asked for as the chat draws it, which starts the translation.
   assert_eq!(app.decorations(Decoration::MessageMark, 900).len(), 1);

   let edited = app.edited().expect("the drawn message is translated");
   assert_eq!(edited.content(), "hello");
   // Drawn again, it is not translated a second time.
   assert_eq!(app.decorations(Decoration::MessageMark, 900).len(), 1);
   assert!(app.edited().is_none());
});

scenario!(translates_a_drawn_message_asked_for_its_note_alone, |app| {
   if matches!(app.host(), Host::Android | Host::Ios) {
      // Phones read a drawn message from their cache, which is empty here.
      return;
   }
   google(app, "hello", "es");
   app.setting("replace").switch(true);
   app.setting("everywhere").switch(true);
   let message = Message::new(900).in_channel(500).saying("hola");
   app.draw_message(&message);

   // Phones ask for the mark on some rows only, and for the note on all.
   assert!(under(app, 900).is_empty());

   let edited = app.edited().expect("the drawn message is translated");
   assert_eq!(edited.content(), "hello");
});

scenario!(translates_a_drawn_message_once_the_service_answers_again, |app| {
   if matches!(app.host(), Host::Android | Host::Ios) {
      // Phones read a drawn message from their cache, which is empty here.
      return;
   }
   let asked = |app: &App| {
      app.fetched()
         .iter()
         .filter(|url| url.starts_with(TRANSLATE))
         .count()
   };
   app.web(TRANSLATE, 429, &());
   app.setting("replace").switch(true);
   app.setting("everywhere").switch(true);
   let message = Message::new(900).in_channel(500).saying("hola");
   app.draw_message(&message);

   // The chat draws it once, and the service is out of quota then.
   let _ = app.decorations(Decoration::MessageMark, 900);
   assert_eq!(asked(app), 1);
   assert!(app.edited().is_none());

   // Nothing draws it again: the plugin asks again by itself.
   google(app, "hello", "es");
   app.wait_until("a second try", |app| asked(app) >= 2);

   let edited = app.edited().expect("the drawn message is translated");
   assert_eq!(edited.content(), "hello");
});

scenario!(leaves_a_message_a_plugin_showed_on_this_device, |app| {
   if matches!(app.host(), Host::Android | Host::Ios) {
      // Phones read a drawn message from their cache, which is empty here.
      return;
   }
   google(app, "hello", "es");
   app.setting("replace").switch(true);
   app.setting("everywhere").switch(true);
   // A preview, say: local messages come from user 0.
   let message = Message::new(900).by(0).in_channel(500).saying("hola");
   app.draw_message(&message);

   let _ = app.decorations(Decoration::MessageMark, 900);

   assert!(app.edited().is_none());
   assert!(app.fetched().is_empty(), "nothing is translated");
});

scenario!(leaves_a_drawn_message_alone_where_nothing_is_picked, |app| {
   google(app, "hello", "es");
   app.setting("replace").switch(true);
   let message = Message::new(900).in_channel(500).saying("hola");
   app.draw_message(&message);

   assert!(app.decorations(Decoration::MessageMark, 900).is_empty());

   assert!(app.edited().is_none());
});
