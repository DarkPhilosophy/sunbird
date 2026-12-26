use phoenix_runtime::{
   Tweak,
   Uninstalled,
};
use plugin_harness::{
   Paths,
   scenario,
};

scenario!(expands_profile_roles, |app| {
   assert_eq!(app.tweaks(), [Tweak::ExpandProfileRoles]);
});

scenario!(a_removed_plugin_is_on_when_installed_again, |app| {
   let path = Paths::from_env(app.host())
      .unwrap()
      .plugins
      .join("always-expand-roles.wasm");
   let component = std::fs::read(path).unwrap();
   let install = || phoenix_runtime::save_wasm("other", &component).unwrap();
   let on = || {
      phoenix_runtime::plugins()
         .iter()
         .any(|plugin| plugin.name == "other" && plugin.state.is_on())
   };
   install();
   assert!(on());
   phoenix_runtime::set_enabled("other", false);
   // An update writes the new version over the old one.
   install();
   assert!(!on(), "an update turned the plugin on");
   assert_eq!(phoenix_runtime::uninstall("other").unwrap(), Uninstalled::Removed);
   install();
   assert!(on());
});
