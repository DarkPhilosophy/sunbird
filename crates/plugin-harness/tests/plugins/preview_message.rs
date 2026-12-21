use phoenix_runtime::MountSlot;
use plugin_harness::scenario;

scenario!(shows_what_the_message_box_holds, |app| {
   let _channel = app.dm().open();
   app.type_message("**bold** and <@42>");
   app.button(MountSlot::ComposerActions).press();

   assert_eq!(app.toasts(), [""; 0]);
   let preview = app.added().expect("the preview is in the chat");
   assert_eq!(preview.content(), "**bold** and <@42>");
   assert_eq!(app.composed(), [""; 0]);
});

scenario!(adds_nothing_while_the_message_box_is_empty, |app| {
   let _channel = app.dm().open();
   app.type_message("  \n");
   app.button(MountSlot::ComposerActions).press();

   assert_eq!(app.toasts(), ["Nothing to preview yet"]);
   assert!(app.added().is_none());
});

scenario!(says_so_without_a_message_box, |app| {
   app.type_message("left in a channel now closed");
   app.button(MountSlot::ComposerActions).press();

   assert_eq!(app.toasts(), ["No message box to preview"]);
   assert!(app.added().is_none());
});
