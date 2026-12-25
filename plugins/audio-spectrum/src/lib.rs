use std::cell::RefCell;

use sunbird::plugin::{
   log::{
      Level,
      write,
   },
   ui::{
      Mounted,
      Visualizer,
      visualize_players,
   },
};

thread_local! {
   static DRAWN: RefCell<Option<Mounted>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy, sunbird_sdk::Choice)]
enum Show {
   #[choice(value = "spectrum", label = "Spectrum")]
   Spectrum,
   #[choice(value = "oscilloscope", label = "Oscilloscope")]
   Oscilloscope,
   #[choice(value = "both", label = "Both")]
   Both,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "show",
      title = "Show",
      description = "The pitches of what you hear as bars, its wave as a line, or both",
      default = Show::Spectrum
   )]
   show:                Show,
   #[setting(
      key = "customSpectrumColor",
      title = "Custom spectrum color",
      default = false
   )]
   custom_spectrum:     bool,
   #[setting(
      key = "spectrumColor",
      title = "Spectrum color",
      default = "#5865f2",
      color
   )]
   spectrum_color:      String,
   #[setting(
      key = "customOscilloscopeColor",
      title = "Custom oscilloscope color",
      default = false
   )]
   custom_oscilloscope: bool,
   #[setting(
      key = "oscilloscopeColor",
      title = "Oscilloscope color",
      default = "#5865f2",
      color
   )]
   oscilloscope_color:  String,
}

fn draw(options: &Options) -> Result<(), String> {
   let rgb = |custom: bool, color: &str| {
      let digits = color.strip_prefix('#').filter(|_| custom)?;
      u32::from_str_radix(digits, 16).ok()
   };
   let drawn = visualize_players(Visualizer {
      oscilloscope:       !matches!(options.show, Show::Spectrum),
      spectrograph:       !matches!(options.show, Show::Oscilloscope),
      oscilloscope_color: rgb(options.custom_oscilloscope, &options.oscilloscope_color),
      spectrograph_color: rgb(options.custom_spectrum, &options.spectrum_color),
   });
   DRAWN.set(Some(drawn.map_err(|err| err.name().to_owned())?));
   Ok(())
}

struct AudioSpectrum;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [],
   description: "Draws audio files and voice messages on their players while they play, as a spectrum, a wave or both",
   version: "0.1.0",
   platform: ["windows-x86_64", "linux-x86_64"],
   min_sunbird: "2026.12.25.0313",
   author: "DarkPhilosophy",
)]
impl Plugin for AudioSpectrum {
   async fn init() -> Result<(), String> {
      draw(&Options::load())
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      if let Err(err) = draw(&options) {
         write(Level::Warn, &format!("players stay as they are: {err}"));
      }
   }
}
