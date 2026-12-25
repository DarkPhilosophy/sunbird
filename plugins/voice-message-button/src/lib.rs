use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   log::{
      Level,
      write,
   },
   types::{
      Icon,
      Place,
   },
   ui::{
      Button,
      ButtonStyle,
      Component,
      Mounted,
      Node,
      Visualizer,
      mount,
      record_voice_message,
      toast,
      visualize_recorder,
   },
};
use sunbird_sdk::Slot;

// A microphone, filling the chat bar's 20px box.
const GLYPH: &str = concat!(
   r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#000" d=""##,
   "M12 2a4 4 0 0 0-4 4v5a4 4 0 0 0 8 0V6a4 4 0 0 0-4-4Z",
   "M5 10a1 1 0 0 1 1 1 6 6 0 0 0 12 0 1 1 0 1 1 2 0 8 8 0 0 1-7 7.94V21h2a1 1 0 1 1 0 2H9a1 1 0 1 1 ",
   "0-2h2v-2.06A8 8 0 0 1 4 11a1 1 0 0 1 1-1Z",
   r##""/></svg>"##,
);

thread_local! {
   static BUTTON: RefCell<Option<(Node, Mounted)>> = const { RefCell::new(None) };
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
      description = "What the recorder draws of your voice, in place of Discord's bars",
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

/// Has recordings drawn as `options` say. The button works without that.
fn draw(options: &Options) {
   let rgb = |custom: bool, color: &str| {
      let digits = color.strip_prefix('#').filter(|_| custom)?;
      u32::from_str_radix(digits, 16).ok()
   };
   let drawn = visualize_recorder(Visualizer {
      oscilloscope:       !matches!(options.show, Show::Spectrum),
      spectrograph:       !matches!(options.show, Show::Oscilloscope),
      oscilloscope_color: rgb(options.custom_oscilloscope, &options.oscilloscope_color),
      spectrograph_color: rgb(options.custom_spectrum, &options.spectrum_color),
   });
   match drawn {
      Ok(drawn) => DRAWN.set(Some(drawn)),
      Err(err) => write(
         Level::Warn,
         &format!("recordings keep Discord's bars: {}", err.name()),
      ),
   }
}

struct VoiceMessageButton;

#[sunbird_sdk::plugin(
   settings: Options,
   grants: [],
   description: "Puts Record Voice Message in the chat bar on Windows and Linux, where Discord keeps it in the + menu, and draws what you record as a spectrum, a wave or both",
   version: "1.1.0",
   platform: ["windows-x86_64", "linux-x86_64"],
   min_sunbird: "2026.12.25.0313",
   author: "DarkPhilosophy",
)]
impl Plugin for VoiceMessageButton {
   async fn init() -> Result<(), String> {
      let button = Node::create(
         0,
         &Component::Button(Button {
            label:    "Record voice message".to_owned(),
            icon:     Some(Icon::Svg(GLYPH.to_owned())),
            style:    ButtonStyle::Icon,
            active:   false,
            disabled: false,
         }),
      )?;
      let mounted = mount(Slot::ComposerActions.name(), &button)
         .map_err(|err| format!("no composer button: {}", err.name()))?;
      BUTTON.set(Some((button, mounted)));
      draw(&Options::load());
      Ok(())
   }

   async fn setting_changed(_key: OptionsKey, options: Options) {
      draw(&options);
   }

   async fn ui_event(_tag: u32, event: Event, place: Place) {
      if !matches!(event, Event::Press) {
         return;
      }
      let opened = place.channel.map(record_voice_message);
      if !matches!(opened, Some(Ok(()))) {
         toast("Discord can't record here");
      }
   }
}
