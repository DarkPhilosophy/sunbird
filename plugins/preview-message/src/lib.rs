//! A button by the message box that shows what it holds as a message in the chat, on this
//! device only, before anything is sent. The message is shown as it would go out: past the send
//! and request hooks of the other plugins, which change it the way they change a real one.

use std::cell::RefCell;

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   messages::{
      LocalMessage,
      composer_text,
      sent_as,
      show_local,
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
      mount,
      toast,
   },
};
use sunbird_sdk::Slot;

// A speech bubble with an eye cut out of it, filling the chat bar's 20px box.
const GLYPH: &str = concat!(
   r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path fill="#000" "##,
   r##"fill-rule="evenodd" d=""##,
   "M4 3h16a2.5 2.5 0 0 1 2.5 2.5v10A2.5 2.5 0 0 1 20 18h-7.1l-4.7 3.6A.75.75 0 0 1 7 21v-3H4a2.5 ",
   "2.5 0 0 1-2.5-2.5v-10A2.5 2.5 0 0 1 4 3Z",
   "M12 6.25c-3.1 0-5.5 2-6.5 4.25 1 2.25 3.4 4.25 6.5 4.25s5.5-2 6.5-4.25c-1-2.25-3.4-4.25-6.5-4.25Z",
   "M12 12.75a2.25 2.25 0 1 0 0-4.5 2.25 2.25 0 0 0 0 4.5Z",
   r##""/></svg>"##,
);

struct Held {
   _button:  Node,
   _mounted: Mounted,
}

thread_local! {
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
   /// The preview in the chat, which a newer one replaces as this drops.
   static PREVIEW: RefCell<Option<LocalMessage>> = const { RefCell::new(None) };
}

struct PreviewMessage;

#[sunbird_sdk::plugin(
   grants: [messages],
   description: "Adds a button that shows how the message you are typing will look, as your other plugins would send it",
   version: "1.0.0",
   author: "DarkPhilosophy",
)]
impl Plugin for PreviewMessage {
   async fn init() -> Result<(), String> {
      let button = Node::create(
         0,
         &Component::Button(Button {
            label:    "Preview message".to_owned(),
            icon:     Some(Icon::Svg(GLYPH.to_owned())),
            style:    ButtonStyle::Icon,
            active:   false,
            disabled: false,
         }),
      )?;
      let mounted = mount(Slot::ComposerActions.name(), &button)
         .map_err(|err| format!("no composer button: {}", err.name()))?;
      HELD.set(Some(Held {
         _button:  button,
         _mounted: mounted,
      }));
      Ok(())
   }

   async fn ui_event(_tag: u32, event: Event, place: Place) {
      if !matches!(event, Event::Press) {
         return;
      }
      let Some(text) = composer_text() else {
         toast("No message box to preview");
         return;
      };
      if text.trim().is_empty() {
         toast("Nothing to preview yet");
         return;
      }
      // The earlier preview goes first, so the chat holds one.
      drop(PREVIEW.take());
      // What the other plugins would make of it on its way out.
      let Some(sent) = sent_as(place, text).await else {
         toast("A plugin would keep this message from being sent");
         return;
      };
      match show_local(place, &sent, "Preview") {
         Some(message) => PREVIEW.set(Some(message)),
         None => toast("Could not preview here"),
      }
   }
}
