use phoenix_runtime::{
   MountSlot,
   Sound,
   Visualizer,
};
use plugin_harness::scenario;

scenario!(opens_the_recorder_in_the_open_channel, |app| {
   let channel = app.dm().open();
   app.button(MountSlot::ComposerActions).press();

   assert_eq!(app.recorders(), [channel.id()]);
   assert_eq!(app.toasts(), [""; 0]);
});

scenario!(says_so_where_no_channel_is_open, |app| {
   app.button(MountSlot::ComposerActions).press();

   assert_eq!(app.recorders(), [0; 0]);
   assert_eq!(app.toasts(), ["Discord can't record here"]);
});

scenario!(draws_recordings_as_chosen, |app| {
   let spectrum = Visualizer {
      oscilloscope:       false,
      spectrograph:       true,
      oscilloscope_color: None,
      spectrograph_color: None,
   };
   assert_eq!(app.visualizer(Sound::Recorded), Some(spectrum));

   app.setting("spectrumColor").pick("#ff8000");
   assert_eq!(app.visualizer(Sound::Recorded), Some(spectrum));

   app.setting("customSpectrumColor").switch(true);
   app.setting("show").pick("both");
   assert_eq!(
      app.visualizer(Sound::Recorded),
      Some(Visualizer {
         oscilloscope: true,
         spectrograph_color: Some(0xFF_80_00),
         ..spectrum
      })
   );
   assert_eq!(app.visualizer(Sound::Played), None);
});
