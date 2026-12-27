use phoenix_runtime::Tweak;
use plugin_harness::scenario;

scenario!(blackens_call_tiles, |app| {
   assert_eq!(app.tweaks(), [Tweak::BlackCallTiles]);
});
