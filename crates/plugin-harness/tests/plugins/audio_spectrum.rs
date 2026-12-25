use phoenix_runtime::{
   Sound,
   Visualizer,
};
use plugin_harness::scenario;

const SPECTRUM: Visualizer = Visualizer {
   oscilloscope:       false,
   spectrograph:       true,
   oscilloscope_color: None,
   spectrograph_color: None,
};

scenario!(draws_what_plays_as_chosen, |app| {
   assert_eq!(app.visualizer(Sound::Played), Some(SPECTRUM));
   assert_eq!(app.visualizer(Sound::Recorded), None);

   app.setting("show").pick("oscilloscope");
   assert_eq!(
      app.visualizer(Sound::Played),
      Some(Visualizer {
         oscilloscope: true,
         spectrograph: false,
         ..SPECTRUM
      })
   );

   app.setting("show").pick("both");
   app.setting("oscilloscopeColor").pick("#ff8000");
   let both = Visualizer {
      oscilloscope: true,
      ..SPECTRUM
   };
   assert_eq!(
      app.visualizer(Sound::Played),
      Some(both),
      "the theme's color"
   );

   app.setting("customOscilloscopeColor").switch(true);
   assert_eq!(
      app.visualizer(Sound::Played),
      Some(Visualizer {
         oscilloscope_color: Some(0xFF_80_00),
         ..both
      })
   );
});
