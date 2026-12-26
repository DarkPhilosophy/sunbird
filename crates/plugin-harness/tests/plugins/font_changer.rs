use std::time::Duration;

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

/// Longer than a search waits for the next letter.
const TYPED: Duration = Duration::from_millis(900);

scenario!(sets_the_one_font_a_search_matches, |app| {
   // Phones pick a face from a list instead.
   if matches!(app.host(), Host::Android) {
      return;
   }

   app.setting("mono").text("jetbrains");
   app.elapse(TYPED);

   assert_eq!(fonts(app), (String::new(), "JetBrains Mono".to_owned()));
});

scenario!(asks_which_font_when_a_search_matches_two, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }
   app.pick(1);

   app.setting("main").text("int");
   app.elapse(TYPED);

   assert_eq!(fonts(app).0, "Inter Display");
});

scenario!(asks_once_the_typing_ends, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }

   app.setting("main").text("in");
   app.setting("main").text("int");
   // A list shown before this has no answer and closes.
   app.pick(1);
   app.elapse(TYPED);

   assert_eq!(fonts(app).0, "Inter Display");
});

scenario!(keeps_the_fonts_when_nothing_matches, |app| {
   if matches!(app.host(), Host::Android) {
      return;
   }
   app.setting("main").text("inter display");
   app.elapse(TYPED);

   app.setting("main").text("comic sans");
   app.elapse(TYPED);

   assert_eq!(fonts(app).0, "Inter Display");
});
