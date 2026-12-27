//! The `ctrl-enter-send` tweak. While a message box has focus, the GPUI key
//! dispatch hands Discord Enter as Shift+Enter, which its keymap binds to a
//! new line, and Ctrl+Enter (Command+Enter on macOS) as Enter, which sends.
//!
//! The search box and other inputs are rich-text editors too, so a focused
//! editor counts only when its entity is one a chat bar drew, and only while
//! that bar draws no suggestion list, whose accept Enter keeps.
//!
//! Since it knows where a window keeps its focus, it also has a press on a
//! plugin's button in the message box leave it where it was, see
//! [`button_pressed`].

use std::{
   cell::Cell,
   ffi::c_void,
   sync::{
      Mutex,
      OnceLock,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::gpui::composer_input::{
   ObserverArgs,
   RichTextFocus,
};

type Observer = unsafe fn(*const u8, *const u8, *mut c_void, *mut c_void);
/// GPUI's `FocusId`, a slot key's two halves.
type FocusId = [u32; 2];

/// Editors and message boxes remembered. A reused slot bumps its version, so
/// a key a closed editor left behind never matches a live one.
const KEPT: usize = 32;

static FOCUS: OnceLock<RichTextFocus> = OnceLock::new();
static ORIGINAL: OnceLock<Observer> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);
/// Each rich-text editor the caret observer ran for, by `FocusId`, with its
/// entity id.
static EDITORS: Mutex<Vec<(FocusId, u64)>> = Mutex::new(Vec::new());
/// The entity ids of the editors chat bars drew, with whether the bar drew a
/// suggestion list that time.
static MESSAGE_BOXES: Mutex<Vec<(u64, bool)>> = Mutex::new(Vec::new());

thread_local! {
   /// What the press being dispatched is about to take the focus from.
   static LEFT: Cell<Option<FocusId>> = const { Cell::new(None) };
   /// The same with what took it, until a key is pressed.
   static TAKEN: Cell<Option<(FocusId, FocusId)>> = const { Cell::new(None) };
   /// What gets the focus back once our dialog is closed.
   static BEHIND: Cell<Option<FocusId>> = const { Cell::new(None) };
}

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   let found = match crate::located::RICH_TEXT_FOCUS.get(ix) {
      Ok(found) => found,
      Err(err) => {
         log::warn!("ctrl-enter-send: {err}");
         return;
      },
   };
   let _ = FOCUS.set(found);
   // SAFETY: installed before Discord runs, and the detour takes and forwards
   // four arguments, as many as either observer takes.
   if let Some(original) = unsafe {
      crate::hook::<Observer>(
         image,
         found.observer,
         observed as *const () as usize,
         "ctrl-enter-send",
      )
   } {
      let _ = ORIGINAL.set(original);
   }
}

pub fn ready() -> bool {
   ORIGINAL.get().is_some() && crate::gpui_shortcuts::ready() && crate::composer::input::located()
}

pub fn enable(on: bool) {
   ON.store(on, Ordering::Release);
}

/// Notes the editor entity a chat bar just drew, and whether it drew
/// suggestions.
pub fn message_box_drawn(entity: u64, suggesting: bool) {
   remember(&MESSAGE_BOXES, (entity, suggesting), |(known, _)| *known == entity);
}

fn remember<T>(list: &Mutex<Vec<T>>, item: T, same: impl Fn(&T) -> bool) {
   let mut list = list.lock().unwrap_or_else(PoisonError::into_inner);
   if let Some(at) = list.iter().position(same) {
      list.remove(at);
   } else if list.len() == KEPT {
      list.remove(0);
   }
   list.push(item);
}

unsafe fn observed(a0: *const u8, a1: *const u8, a2: *mut c_void, a3: *mut c_void) {
   if let Some(layout) = FOCUS.get() {
      let (state, holder) = match layout.args {
         ObserverArgs::Captures => (a1, a0),
         ObserverArgs::Context => (a0, a2.cast_const().cast::<u8>()),
      };
      if !state.is_null() && !holder.is_null() {
         // SAFETY: `state` is the live `RichTextState`, whose `FocusHandle`
         // opens with its id at `handle`. The captures hold a live
         // `&WeakEntity` at `entity`, or the Context holds the `WeakEntity`
         // there, which opens with its entity id.
         let (id, entity) = unsafe {
            let weak = holder.add(layout.entity);
            let weak = match layout.args {
               ObserverArgs::Captures => weak.cast::<*const u8>().read_unaligned(),
               ObserverArgs::Context => weak,
            };
            (
               state.add(layout.handle).cast::<FocusId>().read_unaligned(),
               weak.cast::<u64>().read_unaligned(),
            )
         };
         remember(&EDITORS, (id, entity), |(known, _)| *known == id);
      }
   }
   // SAFETY: forwards the observer's own arguments, and a fourth register a
   // three-argument observer ignores.
   unsafe { (ORIGINAL.wait())(a0, a1, a2, a3) }
}

/// Gives the editor `entity` the focus of `window` as `Window::focus` does,
/// by its `FocusId` in the window's focused slot, which GPUI's next draw
/// hands to focus listeners. Nothing happens before the caret observer saw
/// that editor.
///
/// # Safety
///
/// `window` is the live `&mut Window` being drawn, on GPUI's thread.
pub unsafe fn focus(window: *mut u8, entity: u64) {
   let Some(layout) = FOCUS.get() else {
      return;
   };
   let id = EDITORS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .find_map(|&(id, known)| (known == entity).then_some(id));
   if let Some(id) = id {
      // SAFETY: the caller's live `Window`, whose `Option<FocusId>` sits at
      // `focused` and holds a live editor's id as `Some`.
      unsafe { window.add(layout.focused).cast::<FocusId>().write_unaligned(id) };
   }
}

/// Whether Enter swaps with Ctrl+Enter in `window`: the tweak is held and a
/// message box showing no suggestions has its focus.
///
/// # Safety
///
/// `window` is the live `&mut Window` a key is being dispatched to.
pub unsafe fn swaps(window: *const c_void) -> bool {
   // SAFETY: forwarded from the caller.
   ON.load(Ordering::Acquire) && unsafe { focused(window) }.and_then(suggests) == Some(false)
}

/// Where `window` keeps the `FocusId` that has its focus, with a zero first
/// half for none.
fn slot(window: *const c_void) -> Option<*mut FocusId> {
   let at = FOCUS.get()?.focused;
   Some(window.cast_mut().wrapping_byte_add(at).cast())
}

/// What has the focus of `window`.
///
/// # Safety
///
/// `window` is a live `&Window`.
unsafe fn focused(window: *const c_void) -> Option<FocusId> {
   // SAFETY: the caller's live `Window`.
   let id = unsafe { slot(window)?.read_unaligned() };
   (id[0] != 0).then_some(id)
}

/// Whether the message box with the focus `id` shows suggestions, None when it
/// is no message box.
fn suggests(id: FocusId) -> Option<bool> {
   let entity = EDITORS
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .find_map(|&(known, entity)| (known == id).then_some(entity))?;
   MESSAGE_BOXES
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .iter()
      .find_map(|&(known, suggesting)| (known == entity).then_some(suggesting))
}

/// Notes what has the focus of `window` as a plugin's button is pressed. The
/// wrapper with the button's tooltip, which is Discord's, takes it next, and
/// [`press_over`] gives it back.
///
/// # Safety
///
/// `window` is the live `&Window` the press is dispatched to.
pub unsafe fn button_pressed(window: *const c_void) {
   // SAFETY: forwarded from the caller.
   LEFT.set(unsafe { focused(window) });
}

/// Gives the focus back that a press on a plugin's button took.
///
/// # Safety
///
/// `window` is the live `&mut Window` an input was just dispatched to.
pub unsafe fn press_over(window: *mut c_void) {
   let Some((left, slot)) = LEFT.take().zip(slot(window)) else {
      return;
   };
   // SAFETY: the caller's live `Window`.
   unsafe {
      TAKEN.set(Some((left, slot.read_unaligned())));
      slot.write_unaligned(left);
   }
}

/// Lets a dialog that a plugin's button opened keep keys from the text behind
/// it, and returns whether the focus moved. Our dialogs have no focus of their
/// own, so the button has it while one is `open`.
///
/// # Safety
///
/// `window` is the live `&mut Window` the dialog is drawn into, or was.
pub unsafe fn dialog_drawn(window: *mut c_void, open: bool) -> bool {
   // SAFETY: the caller's live `Window`.
   let now = unsafe { focused(window) };
   let next = if open {
      TAKEN.take().and_then(|(left, button)| {
         (now == Some(left)).then(|| {
            BEHIND.set(Some(left));
            button
         })
      })
   } else {
      // A message box that has the focus by now is in a channel opened from
      // the dialog.
      BEHIND.take().filter(|_| now.and_then(suggests).is_none())
   };
   let Some((next, slot)) = next.zip(slot(window)) else {
      return false;
   };
   // SAFETY: as above.
   unsafe { slot.write_unaligned(next) };
   true
}

/// Notes a key, after which a dialog that opens is not the button's.
pub fn key_pressed() {
   TAKEN.set(None);
}

#[cfg(test)]
mod tests {
   use super::*;

   const TEXT: FocusId = [1, 1];
   const SEARCH: FocusId = [1, 2];
   const BUTTON: FocusId = [1, 3];
   const DONE: FocusId = [1, 4];
   const OTHER_TEXT: FocusId = [1, 5];

   #[test]
   fn a_press_on_a_button_leaves_the_focus_where_it_was() {
      // The window is just the slot.
      let _ = FOCUS.set(RichTextFocus {
         observer: 0,
         args:     ObserverArgs::Captures,
         entity:   0,
         handle:   0,
         focused:  0,
      });
      for (id, entity) in [(TEXT, 10), (SEARCH, 20), (OTHER_TEXT, 30)] {
         remember(&EDITORS, (id, entity), |(known, _)| *known == id);
      }
      message_box_drawn(10, false);
      message_box_drawn(30, true);
      assert_eq!([TEXT, SEARCH, OTHER_TEXT].map(suggests), [
         Some(false),
         None,
         Some(true)
      ]);

      let mut window = TEXT;
      let slot = &raw mut window;
      // SAFETY: the slot outlives every use.
      let focus = |id| unsafe { slot.write(id) };
      // SAFETY: as above.
      let press = |from| unsafe {
         slot.write(from);
         button_pressed(slot.cast());
         slot.write(BUTTON);
         press_over(slot.cast());
         slot.read()
      };
      // SAFETY: as above.
      let dialog = |open| unsafe {
         dialog_drawn(slot.cast(), open);
         slot.read()
      };
      assert_eq!(press([0, 0]), BUTTON, "nothing had it");
      for had in [TEXT, SEARCH] {
         assert_eq!(press(had), had, "typing goes on");
         assert_eq!(dialog(false), had);
         assert_eq!(dialog(true), BUTTON, "but not behind a dialog");
         focus(DONE);
         assert_eq!(dialog(true), DONE, "pressed in the dialog");
         assert_eq!(dialog(false), had, "and goes on after it");
         focus(BUTTON);
         assert_eq!(dialog(false), BUTTON, "once");
      }

      press(TEXT);
      dialog(true);
      focus(OTHER_TEXT);
      assert_eq!(dialog(false), OTHER_TEXT, "the dialog opened a channel");

      press(TEXT);
      key_pressed();
      assert_eq!(dialog(true), TEXT, "a dialog opened later in another way");
      assert_eq!(dialog(false), TEXT);
   }
}
