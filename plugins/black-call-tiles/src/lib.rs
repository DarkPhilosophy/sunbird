use std::cell::RefCell;

use sunbird::plugin::{
   log::{
      Level,
      write,
   },
   tweaks::{
      Held,
      take,
   },
};
use sunbird_sdk::Tweak;

thread_local! {
   static HELD: RefCell<Option<Held>> = const { RefCell::new(None) };
}

struct BlackCallTiles;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [],
   description: "Puts black behind the people in a call, in place of the colours of their avatars (Desktop)",
   version: "1.0.0",
   min_sunbird: "2026.12.27.1942",
   author: "DarkPhilosophy",
)]
impl Plugin for BlackCallTiles {
   async fn init() -> Result<(), String> {
      match take(Tweak::BlackCallTiles.name()) {
         Ok(held) => HELD.set(Some(held)),
         Err(err) => {
            write(
               Level::Warn,
               &format!(
                  "call tiles keep their colours on this build of Phoenix: {}",
                  err.name()
               ),
            )
         },
      }
      Ok(())
   }
}
