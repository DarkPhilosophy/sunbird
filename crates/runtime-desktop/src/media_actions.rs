//! Plugin buttons on the images and videos in messages, in a row beside
//! Discord's GIF favorite star and shown with it.
//!
//! The star's selector knows the media but not its message, so the row a
//! press lands in tells: [`crate::double_click`]'s row listener notes it in
//! the capture phase, which GPUI runs for every listener before the bubble
//! phase the buttons answer in.

use std::{
   ffi::c_void,
   ptr,
   sync::{
      Mutex,
      PoisonError,
      RwLock,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
   time::{
      Duration,
      Instant,
   },
};

use phoenix_runtime::{
   UiRefusal,
   WasmMediaAction,
};

use crate::{
   gpui::{
      self,
      RawAnyElement,
      RcFnVtbl,
   },
   modal,
};

const POSITION_ABSOLUTE: u8 = 1;
const CURSOR_POINTING_HAND: u8 = 5;
const ALIGN_CENTER: u8 = 4;
/// Where the row starts: past the star, which sits 6px in and is 32px wide.
const TOP_PX: f32 = 6.0;
const LEFT_PX: f32 = 42.0;
const BUTTON_PX: f32 = 32.0;
const ICON_PX: f32 = 20.0;
/// How long a row noted for a press stays the press's, well past one
/// dispatch.
const PRESS_WINDOW: Duration = Duration::from_millis(250);

struct Button {
   action: u64,
   label:  String,
   icon:   Option<&'static str>,
}

static BUTTONS: RwLock<Vec<Button>> = RwLock::new(Vec::new());
static ACTIVE: AtomicBool = AtomicBool::new(false);
static DRAWN: AtomicBool = AtomicBool::new(false);
/// The message the row under the last press renders, the press's event and
/// when.
static PRESSED: Mutex<Option<(u64, usize, Instant)>> = Mutex::new(None);

/// Whether a plugin added a button.
pub fn active() -> bool {
   ACTIVE.load(Ordering::Acquire)
}

/// Adds `action`'s button, where the star and mouse listeners were found.
pub fn added(action: &WasmMediaAction) -> Result<(), UiRefusal> {
   if !crate::favorite_media::ready() || !modal::listens() || !gpui::located() {
      return Err(UiRefusal::NotFoundInThisBuild);
   }
   let mut buttons = BUTTONS.write().unwrap_or_else(PoisonError::into_inner);
   if buttons.len() >= 8 {
      return Err(UiRefusal::Failed);
   }
   buttons.push(Button {
      action: action.id,
      label:  action.row.label.clone(),
      icon:   action.row.icon.as_ref().and_then(crate::icons::path),
   });
   drop(buttons);
   ACTIVE.store(true, Ordering::Release);
   log::info!(
      "media buttons: {} added {:?}",
      action.plugin,
      action.row.label
   );
   Ok(())
}

pub fn removed(action: u64) {
   let mut buttons = BUTTONS.write().unwrap_or_else(PoisonError::into_inner);
   buttons.retain(|button| button.action != action);
   ACTIVE.store(!buttons.is_empty(), Ordering::Release);
}

/// Notes that the press `event` is over the row of `message`.
pub fn note_row(message: u64, event: *const c_void) {
   if active() {
      *PRESSED.lock().unwrap_or_else(PoisonError::into_inner) =
         Some((message, event.addr(), Instant::now()));
   }
}

/// The message the row under press `event` renders.
fn pressed_row(event: *const c_void) -> Option<u64> {
   PRESSED
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .filter(|(_, at, when)| *at == event.addr() && when.elapsed() < PRESS_WINDOW)
      .map(|(message, ..)| message)
}

/// Puts the buttons beside the star the selector wrote to `out`, an
/// `Option<AnyElement>`.
///
/// # Safety
///
/// `out` is the selector's initialized return slot, on the UI thread.
pub unsafe fn decorate(out: *mut u8) {
   // SAFETY: `None` is a zero first word, else `out` holds the element.
   if !active() || unsafe { out.cast::<u64>().read_unaligned() } == 0 {
      return;
   }
   let buttons = BUTTONS.read().unwrap_or_else(PoisonError::into_inner);
   let Some(mut row) = gpui::h_row(4.0, false) else {
      return;
   };
   gpui::style_div(&mut row, |s| {
      s.set(s.at.position, POSITION_ABSOLUTE);
      s.length(s.at.inset[0], gpui::gpui_px(TOP_PX));
      s.length(s.at.inset[3], gpui::gpui_px(LEFT_PX));
   });
   for button in buttons.iter() {
      if let Some(mut element) = element(button) {
         gpui::push_any(&mut row, &mut element);
      }
   }
   drop(buttons);
   let Some(mut layer) = gpui::raw_div() else {
      return;
   };
   gpui::style_div(&mut layer, |s| {
      s.set(s.at.position, POSITION_ABSOLUTE);
      s.lengths(&s.at.inset, gpui::gpui_px(0.0));
   });
   // SAFETY: the slot holds a live element, moved out here and replaced by
   // the layer that owns it.
   let mut star = unsafe { ptr::read_unaligned(out.cast::<RawAnyElement>()) };
   if !gpui::push_any(&mut layer, &mut star) {
      // SAFETY: the star was not moved, so it goes back.
      unsafe { ptr::write_unaligned(out.cast::<RawAnyElement>(), star) };
      return;
   }
   let layer = gpui::push_div(layer, row);
   gpui::write_any(layer, out.cast());
   if !DRAWN.swap(true, Ordering::Relaxed) {
      log::info!("media buttons: first drawn beside a star");
   }
}

fn element(button: &Button) -> Option<RawAnyElement> {
   let mut cell = gpui::raw_div()?;
   gpui::style_div(&mut cell, |s| {
      s.set(s.at.mouse_cursor, CURSOR_POINTING_HAND);
      s.set(s.at.align_items, ALIGN_CENTER);
      s.length(s.at.size[0], gpui::gpui_px(BUTTON_PX));
      s.length(s.at.size[1], gpui::gpui_px(BUTTON_PX));
      s.lengths(&s.at.padding, gpui::gpui_px(6.0));
      s.lengths(&s.at.corner_radii, gpui::gpui_px(5.0));
      s.solid_background(gpui::argb_to_hsla(0xCC00_0000));
   });
   let white = gpui::argb_to_hsla(0xFFFF_FFFF);
   let mut content = button
      .icon
      .and_then(|icon| gpui::svg_any(icon, gpui::gpui_px(ICON_PX), white))
      .or_else(|| gpui::str_to_any(&button.label))?;
   gpui::push_any(&mut cell, &mut content);
   // The action's id is never 0, so the data pointer is never null.
   modal::listen_mouse_down(&mut cell, button.action as *mut u8, &PRESS_VTBL);
   let id = format!("sunbird-media-action-{}", button.action);
   crate::composer::buttons::with_tooltip(cell, &id, &button.label)
}

/// A press on a button. Zero-sized, so the action rides in the data pointer,
/// which GPUI never reads or frees.
static PRESS_VTBL: RcFnVtbl = RcFnVtbl {
   drop_in_place: noop_drop as *const c_void,
   size:          0,
   align:         1,
   call_once:     press as *const c_void,
   call_mut:      press as *const c_void,
   call:          press as *const c_void,
   extra:         ptr::null(),
};

const unsafe extern "C" fn noop_drop(_data: *mut u8) {}

/// Rust ABI like the `Fn::call` slot it fills, see `modal::scrim_press`.
unsafe fn press(
   data: *const u8,
   event: *mut u8,
   phase: u8,
   hitbox: *const c_void,
   window: *const c_void,
   app: *mut u8,
) {
   let _ = std::panic::catch_unwind(|| {
      if phase != modal::PHASE_BUBBLE
         || !modal::hovered(hitbox, window)
         || !crate::double_click::primary_press(event.cast())
      {
         return;
      }
      let Some(message) = pressed_row(event.cast()) else {
         return;
      };
      // The media under the button would open its viewer.
      // SAFETY: `app` is the live `&mut App` GPUI handed this listener.
      unsafe { modal::stop_propagation(app) };
      let json = crate::rows::json(message).map_or_else(
         || format!("{{\"id\":\"{message}\"}}"),
         |json| json.to_string(),
      );
      log::debug!("media buttons: pressed on {message}");
      phoenix_runtime::wasm_media_press(data as u64, &json);
   });
}
