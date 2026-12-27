use phoenix_runtime::MountSlot;
use plugin_harness::{
   Host,
   scenario,
};

scenario!(the_picked_color_reaches_the_badge, |app| {
   if matches!(app.host(), Host::Android | Host::Ios) {
      return;
   }
   let button = app.button(MountSlot::HeaderActions);
   button.press();
   let page = app.page();
   assert!(page.is_by(&button));
   assert_eq!(page.badge_color(), Some(0x58_65F2));
   page.pick_color(0x01_2ABC);
   assert_eq!(app.page().badge_color(), Some(0x01_2ABC));
});
