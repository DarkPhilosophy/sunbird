use phoenix_runtime::Look;
use plugin_harness::{
   App,
   Host,
   scenario,
};

/// The main and code fonts that are on. The harness has Inter, Inter Display
/// and JetBrains Mono installed.
fn fonts(app: &App) -> (String, String) {
   let looks = app.looks();
   let [Look::Fonts { main, mono }] = &looks[..] else {
      panic!("one pair of fonts is on, not {looks:?}");
   };
   (main.clone(), mono.clone())
}

scenario!(sets_the_one_font_a_search_matches, |app| {
   // Phones pick a face from a list instead.
   if matches!(app.host(), Host::Android) {
      return;
   }

   app.setting("mono").text("jetbrains");
   app.wait_until("setting the code font", |app| {
      fonts(app) == (String::new(), "JetBrains Mono".to_owned())
   });
});

scenario!(asks_which_font_when_a_search_matches_two, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }
   app.pick(1);

   app.setting("main").text("int");
   app.wait_until("setting the picked font", |app| fonts(app).0 == "Inter Display");
});

scenario!(asks_once_the_typing_ends, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }

   app.setting("main").text("in");
   app.setting("main").text("int");
   app.pick(1);
   // For a second list, which must not come.
   app.pick(1);
   app.wait_until("setting the picked font", |app| fonts(app).0 == "Inter Display");

   assert_eq!(app.pickers(), 1);
});

scenario!(keeps_the_fonts_when_nothing_matches, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }
   app.setting("main").text("inter display");
   app.wait_until("setting the font", |app| fonts(app).0 == "Inter Display");

   app.setting("main").text("comic sans");
   app.wait_until("saying that nothing matches", |app| app.pickers() == 1);

   assert_eq!(fonts(app).0, "Inter Display");
});

scenario!(
   leaves_out_a_picked_font_that_is_gone,
   storage = Some(r#"{"main":"Inter","mono":"Fira Code"}"#),
   |app| {
      if matches!(app.host(), Host::Android) {
         return;
      }

      assert_eq!(fonts(app), ("Inter".to_owned(), String::new()));
   }
);
