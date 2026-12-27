use phoenix_runtime::MountSlot;
use plugin_harness::{
   Host,
   scenario,
};

scenario!(shrug_inserts_only_in_the_pressed_box_while_visible, |app| {
   let parent = app.dm().open();
   app.type_message("hello ");
   let thread = app.dm().open_beside(parent);
   let shrug = app.button(MountSlot::ComposerActions);
   if !app.host().desktop() {
      shrug.press_in(parent);
      assert_eq!(app.composed(), [""; 0]);
      shrug.press_in(thread);
      assert_eq!(thread.draft().as_deref(), Some(r"¯\_(ツ)_/¯"));
      return;
   }
   shrug.press_in(parent);
   assert_eq!(parent.draft().as_deref(), Some(r"hello ¯\_(ツ)_/¯"));
   assert_eq!(thread.draft().as_deref(), Some(""));

   let _only = thread.open();
   shrug.press_in(parent);
   assert_eq!(app.composed(), [r"¯\_(ツ)_/¯"]);
   assert_eq!(thread.draft().as_deref(), Some(""));
});

scenario!(the_picked_color_reaches_the_badge, |app| {
   if matches!(app.host(), Host::Android | Host::Ios) {
      return;
   }
   app.button(MountSlot::HeaderActions).press();
   let page = app.page();
   assert_eq!(page.badge_color(), Some(0x58_65F2));
   page.pick_color(0x01_2ABC);
   assert_eq!(app.page().badge_color(), Some(0x01_2ABC));
});
