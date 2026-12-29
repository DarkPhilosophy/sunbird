//! Where the first and the last line of Android's message box end.
//!
//! The box is an `EditText`, which gives all its lines one width, while the
//! buttons plugins add stand beside the first one only, and Send beside the
//! last. So the space such a line has to end at takes up what is left of it: a
//! see-through `ImageSpan` lies on that space, and Android puts the next word
//! on the next line. The draft stays as it was typed.
//!
//! All of it happens on the main thread, which owns the views.

use std::{
   ffi::CStr,
   ptr,
   sync::{
      Mutex,
      MutexGuard,
      PoisonError,
      atomic::{
         AtomicBool,
         Ordering,
      },
   },
};

use jni_sys::{
   JNI_FALSE,
   JNIEnv,
   jclass,
   jint,
   jmethodID,
   jobject,
   jvalue,
};

use crate::{
   jvm::{
      self,
      Class,
      STRING,
      class,
      jni,
      signature,
   },
   main_thread,
   patches::{
      self,
      Fit,
      line_end,
      reads_rightwards,
   },
};

const VIEW: Class = class!(android::view::View);
const EDIT_TEXT: Class = class!(android::widget::EditText);
const WINDOW_INSPECTOR: Class = class!(android::view::inspector::WindowInspector);
const LIST: Class = class!(java::util::List);
const ARRAY_LIST: Class = class!(java::util::ArrayList);
const OBJECT: Class = class!(java::lang::Object);
const CHAR_SEQUENCE: Class = class!(java::lang::CharSequence);
const EDITABLE: Class = class!(android::text::Editable);
const BUILDER: Class = class!(android::text::SpannableStringBuilder);
const LAYOUT: Class = class!(android::text::Layout);
const STATIC_LAYOUT: Class = class!(android::text::StaticLayout);
const LAYOUT_BUILDER: Class = class!(android::text::StaticLayout.Builder);
const TEXT_PAINT: Class = class!(android::text::TextPaint);
const DRAWABLE: Class = class!(android::graphics::drawable::Drawable);
const COLOR_DRAWABLE: Class = class!(android::graphics::drawable::ColorDrawable);
const IMAGE_SPAN: Class = class!(android::text::style::ImageSpan);

/// `View.FIND_VIEWS_WITH_TEXT`.
const WITH_TEXT: jint = 1;
/// `ImageSpan.ALIGN_BASELINE`.
const ON_BASELINE: jint = 1;
/// `Spanned.SPAN_EXCLUSIVE_EXCLUSIVE`.
const EXCLUSIVE: jint = 0x21;
/// What Send needs under the text, in dp, being higher than a line: to clear
/// the line above it, or the buttons where those are all there is above it.
const CLEAR_OF_LINE: f32 = 8.0;
const CLEAR_OF_BUTTONS: f32 = 12.0;
/// How far the field may be from the width worked out for it, in dp.
const SLACK: f32 = 10.0;
/// A frame, after which the field is looked at again while it is laid out.
const FRAME: i64 = 16;
/// How many frames it gets for that.
const TRIES: u8 = 25;
/// After this long a field that still holds more than it shows scrolls.
const SETTLED: i64 = 200;

/// What is to be found out about the message box, in dp.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
   pub text:   String,
   /// How wide a line of the text is where the box is now.
   pub now:    f32,
   /// The same with the buttons beside the first line, if they may be.
   pub beside: Option<Beside>,
   /// The same with the buttons on a line of their own.
   pub apart:  f32,
   /// What Send takes of the last line.
   pub send:   f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Beside {
   pub width: f32,
   /// How much of it a text may have that shares its only line with the buttons
   /// and Send.
   pub line:  f32,
   /// How much of it the first of several lines has, beside the buttons alone.
   pub first: f32,
}

struct Work {
   ask:     Option<Ask>,
   tries:   u8,
   /// The answer was given, and it only remains to see whether the field
   /// scrolls.
   settled: bool,
}

/// A space a line ends at, and the width in pixels that is left of the line.
type End = (jint, jint);

/// The ends of the draft's first line and of the one before its last.
type Ends = [Option<End>; 2];

/// What lies on a space a line ends at.
struct Blank {
   drawable: jobject,
   span:     jobject,
   end:      Option<End>,
}

/// The message box last seen, with a blank for each of the [`Ends`].
struct Field {
   view:   jobject,
   blanks: [Blank; 2],
   /// How many lines the field shows, once it was seen to scroll.
   rows:   Option<jint>,
}

// SAFETY: its objects are global references, which every thread may use. Only
// the main thread does.
unsafe impl Send for Blank {}
// SAFETY: as above.
unsafe impl Send for Field {}

static WORK: Mutex<Work> = Mutex::new(Work {
   ask:     None,
   tries:   0,
   settled: false,
});
static FIELD: Mutex<Option<Field>> = Mutex::new(None);
static TOLD: AtomicBool = AtomicBool::new(false);

fn field() -> MutexGuard<'static, Option<Field>> {
   FIELD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Gets ready to look at the box, and tells whether [`fit`] can answer.
pub fn start() -> bool {
   main_thread::install(look)
      .inspect_err(|err| log::warn!("message field: no way to the main thread: {err}"))
      .is_ok()
}

/// Asks how the draft fits, which [`patches::composer_fitted`] is told.
/// Without an `ask` the box gets back its own line ends.
pub fn fit(ask: Option<Ask>) {
   *WORK.lock().unwrap_or_else(PoisonError::into_inner) = Work {
      ask,
      tries: 0,
      settled: false,
   };
   main_thread::run_in(0);
}

/// What a look at the field came to.
enum Seen {
   /// It is not laid out for where the box is now.
   Early,
   Fits {
      fit:       Fit,
      /// It holds more lines than it shows, or was not yet made higher.
      overflows: bool,
   },
}

fn look() {
   let (ask, tries, settled) = {
      let work = WORK.lock().unwrap_or_else(PoisonError::into_inner);
      (work.ask.clone(), work.tries, work.settled)
   };
   let Some(env) = jvm::env() else {
      return;
   };
   // SAFETY: `env` is this thread's, and every local reference made in between
   // goes with the frame.
   let seen = unsafe {
      if jni!(env, PushLocalFrame, 64) != 0 {
         jvm::clear_exception(env);
         return;
      }
      let java = Java { env };
      let seen = ask.as_ref().map_or_else(
         || java.leave().map(|()| None),
         |ask| java.look_at(ask, settled).map(Some),
      );
      jni!(env, PopLocalFrame, ptr::null_mut());
      seen
   };
   let fit = match seen {
      Ok(None) => return,
      Ok(Some(Seen::Early)) if tries < TRIES => {
         let mut work = WORK.lock().unwrap_or_else(PoisonError::into_inner);
         if work.ask == ask {
            work.tries = tries + 1;
         }
         drop(work);
         main_thread::run_in(FRAME);
         return;
      },
      Ok(Some(Seen::Early)) => {
         tell_once("the field is not where it was put");
         Fit::Unknown
      },
      Ok(Some(Seen::Fits { fit, overflows })) => {
         if overflows && !settled {
            let mut work = WORK.lock().unwrap_or_else(PoisonError::into_inner);
            if work.ask == ask {
               work.settled = true;
               drop(work);
               main_thread::run_in(SETTLED);
            }
         }
         fit
      },
      Err(err) => {
         tell_once(&err);
         Fit::Unknown
      },
   };
   if let Some(ask) = ask {
      patches::composer_fitted(ask.text, fit);
   }
}

fn tell_once(what: &str) {
   if !TOLD.swap(true, Ordering::Relaxed) {
      log::warn!("message field: {what}");
   }
}

/// Calls on the main thread's Java objects. Every one that threw is an error.
#[derive(Clone, Copy)]
struct Java {
   env: *mut JNIEnv,
}

/// The functions are unsafe because they take Java objects: each has to be a
/// live one of the class its name says, on the thread `env` is for.
impl Java {
   /// Fits the draft in the box to `ask`.
   unsafe fn look_at(self, ask: &Ask, settled: bool) -> Result<Seen, String> {
      let wanted = ask.text.encode_utf16().collect::<Vec<_>>();
      let held = field().take();
      // SAFETY: as the caller's. What a `Field` has are global references.
      unsafe {
         let kept = match held {
            Some(old) => {
               let held = self.holds(old.view, &wanted);
               if held == Ok(true) {
                  Some(old)
               } else {
                  self.let_go(&old)?;
                  held?;
                  None
               }
            },
            None => None,
         };
         let mut found = if let Some(kept) = kept {
            kept
         } else {
            let Some(view) = self.find(&wanted)? else {
               return Ok(Seen::Early);
            };
            self.new_field(view)?
         };
         let seen = self.measure(&mut found, &wanted, ask, settled);
         *field() = Some(found);
         seen
      }
   }

   /// Gives the box back its own line ends.
   unsafe fn leave(self) -> Result<(), String> {
      let Some(old) = field().take() else {
         return Ok(());
      };
      // SAFETY: as the caller's. What a `Field` has are global references.
      unsafe { self.let_go(&old) }
   }

   /// Clears `old` and drops its references, even when it could not be cleared.
   unsafe fn let_go(self, old: &Field) -> Result<(), String> {
      // SAFETY: as the caller's.
      unsafe {
         let cleared = self.clear(old);
         self.drop_field(old);
         cleared
      }
   }

   /// Fits the `text` in `field` to `ask`.
   unsafe fn measure(
      self,
      field: &mut Field,
      text: &[u16],
      ask: &Ask,
      settled: bool,
   ) -> Result<Seen, String> {
      // SAFETY: as the caller's. Every object used here was just returned by a
      // method with that return type, and is checked.
      unsafe {
         let view = field.view;
         if self.boolean(view, c"isLayoutRequested")? {
            return Ok(Seen::Early);
         }
         let paint = self.object(view, c"getPaint", signature!(() -> TEXT_PAINT), &[])?;
         let density = self.density(paint)?;
         let real = self.int(view, c"getWidth")?
            - self.int(view, c"getCompoundPaddingLeft")?
            - self.int(view, c"getCompoundPaddingRight")?;
         #[expect(clippy::cast_precision_loss, reason = "a width on a screen")]
         let real = real as f32;
         if ask.now.mul_add(-density, real).abs() > SLACK * density {
            return Ok(Seen::Early);
         }
         let row = self.int(view, c"getLineHeight")?;
         let overflows = self.overflows(view, row)?;
         let shown = self.shown(view)? / row.max(1);
         if overflows && settled {
            field.rows = Some(shown);
         } else if field.rows.is_some_and(|rows| shown > rows) {
            // It got more room since.
            field.rows = None;
         }
         let draft = self.object(view, c"getText", signature!(() -> EDITABLE), &[])?;
         // Measured on a copy without our blanks, so it is the text's own
         // width.
         let copy = self.new_object(BUILDER, signature!((CHAR_SEQUENCE) -> void), &[jvalue {
            l: draft,
         }])?;
         for blank in &field.blanks {
            self.remove(copy, blank)?;
         }
         #[expect(clippy::cast_precision_loss, reason = "a height on a screen")]
         let row = (row as f32 / density).ceil();
         let (fit, ends) = if reads_rightwards(text) {
            (Fit::Unknown, [None; 2])
         } else {
            Draft {
               java: self,
               copy,
               paint,
               view,
               text,
               density,
               row,
               most: field.rows,
            }
            .fit(ask, real)?
         };
         for (blank, end) in field.blanks.iter_mut().zip(ends) {
            self.mark(blank, draft, end)?;
         }
         Ok(Seen::Fits { fit, overflows })
      }
   }

   /// Whether the field holds more than it shows.
   unsafe fn overflows(self, view: jobject, row: jint) -> Result<bool, String> {
      // SAFETY: as the caller's.
      unsafe {
         let layout = self.maybe_object(view, c"getLayout", signature!(() -> LAYOUT), &[])?;
         if layout.is_null() {
            return Ok(false);
         }
         Ok(self.int(layout, c"getHeight")? > self.shown(view)? + row / 2)
      }
   }

   /// How high what the field shows of its text is.
   unsafe fn shown(self, view: jobject) -> Result<jint, String> {
      // SAFETY: as the caller's.
      unsafe {
         Ok(self.int(view, c"getHeight")?
            - self.int(view, c"getCompoundPaddingTop")?
            - self.int(view, c"getCompoundPaddingBottom")?)
      }
   }

   /// Puts `blank` on the space of `draft` a line is to end at, or takes it
   /// away.
   unsafe fn mark(self, blank: &mut Blank, draft: jobject, end: Option<End>) -> Result<(), String> {
      let object = |l| jvalue { l };
      let int = |i| jvalue { i };
      // SAFETY: as the caller's.
      unsafe {
         let at = self.int_of(draft, c"getSpanStart", signature!((OBJECT) -> int), &[
            object(blank.span),
         ])?;
         let now = blank.end.filter(|(space, _)| *space == at);
         if now == end && (end.is_some() || at < 0) {
            return Ok(());
         }
         blank.end = end;
         if at >= 0 {
            self.remove(draft, blank)?;
         }
         let Some((space, width)) = end else {
            return Ok(());
         };
         self.void(
            blank.drawable,
            c"setBounds",
            signature!((int, int, int, int) -> void),
            &[int(0), int(0), int(width), int(1)],
         )?;
         self.void(
            draft,
            c"setSpan",
            signature!((OBJECT, int, int, int) -> void),
            &[
               object(blank.span),
               int(space),
               int(space + 1),
               int(EXCLUSIVE),
            ],
         )
      }
   }

   /// Takes `blank` off `text`, if it lies there.
   unsafe fn remove(self, text: jobject, blank: &Blank) -> Result<(), String> {
      // SAFETY: as the caller's.
      unsafe {
         self.void(text, c"removeSpan", signature!((OBJECT) -> void), &[
            jvalue { l: blank.span },
         ])
      }
   }

   unsafe fn clear(self, field: &Field) -> Result<(), String> {
      // SAFETY: as the caller's.
      unsafe {
         let draft = self.object(field.view, c"getText", signature!(() -> EDITABLE), &[])?;
         for blank in &field.blanks {
            self.remove(draft, blank)?;
         }
      }
      Ok(())
   }

   unsafe fn new_field(self, view: jobject) -> Result<Field, String> {
      const NONE: Blank = Blank {
         drawable: ptr::null_mut(),
         span:     ptr::null_mut(),
         end:      None,
      };
      let mut field = Field {
         view:   ptr::null_mut(),
         blanks: [NONE; 2],
         rows:   None,
      };
      // SAFETY: as the caller's.
      unsafe {
         if let Err(err) = self.fill(&mut field, view) {
            self.drop_field(&field);
            return Err(err);
         }
      }
      Ok(field)
   }

   /// Gives `field` its references, those before the first that fails.
   unsafe fn fill(self, field: &mut Field, view: jobject) -> Result<(), String> {
      // SAFETY: as the caller's.
      unsafe {
         field.view = self.global(view)?;
         for blank in &mut field.blanks {
            self.fill_blank(blank)?;
         }
      }
      Ok(())
   }

   /// A global reference to `object`.
   unsafe fn global(self, object: jobject) -> Result<jobject, String> {
      // SAFETY: as the caller's.
      self.checked(unsafe { jni!(self.env, NewGlobalRef, object) })
   }

   unsafe fn fill_blank(self, blank: &mut Blank) -> Result<(), String> {
      // SAFETY: as the caller's. The references made global are live ones.
      unsafe {
         let drawable = self.new_object(COLOR_DRAWABLE, signature!((int) -> void), &[jvalue {
            i: 0,
         }])?;
         let span = self.new_object(IMAGE_SPAN, signature!((DRAWABLE, int) -> void), &[
            jvalue { l: drawable },
            jvalue { i: ON_BASELINE },
         ])?;
         blank.drawable = self.global(drawable)?;
         blank.span = self.global(span)?;
      }
      Ok(())
   }

   unsafe fn drop_field(self, field: &Field) {
      let [first, last] = &field.blanks;
      for object in [
         field.view,
         first.drawable,
         first.span,
         last.drawable,
         last.span,
      ] {
         // SAFETY: the global references `fill` made, dropped once, or null,
         // which JNI takes.
         unsafe { jni!(self.env, DeleteGlobalRef, object) };
      }
   }

   /// The message box on screen that holds `text`.
   unsafe fn find(self, text: &[u16]) -> Result<Option<jobject>, String> {
      // SAFETY: as the caller's.
      unsafe {
         let edit_text = EDIT_TEXT.find(self.env)?;
         let inspector = WINDOW_INSPECTOR.find(self.env)?;
         let windows = jvm::static_method(
            self.env,
            inspector,
            c"getGlobalWindowViews",
            signature!(() -> LIST),
         )?;
         let roots = jni!(
            self.env,
            CallStaticObjectMethodA,
            inspector,
            windows,
            ptr::null()
         );
         let roots = self.checked(roots)?;
         let is_box = |view: jobject| -> Result<bool, String> {
            Ok(!view.is_null()
               && jni!(self.env, IsInstanceOf, view, edit_text) != JNI_FALSE
               && self.holds(view, text)?)
         };
         let mut views = Vec::new();
         for index in 0..self.int(roots, c"size")? {
            let root = self.at(roots, index)?;
            let focused = self.maybe_object(root, c"findFocus", signature!(() -> VIEW), &[])?;
            if is_box(focused)? {
               return Ok(Some(focused));
            }
            views.push(root);
         }
         // A draft that was there when its chat opened.
         let searched = jni!(self.env, NewString, text.as_ptr(), java_index(text.len())?);
         let searched = self.checked(searched)?;
         for root in views {
            let found = self.new_object(ARRAY_LIST, signature!(() -> void), &[])?;
            self.void(
               root,
               c"findViewsWithText",
               signature!((ARRAY_LIST, CHAR_SEQUENCE, int) -> void),
               &[jvalue { l: found }, jvalue { l: searched }, jvalue {
                  i: WITH_TEXT,
               }],
            )?;
            for index in 0..self.int(found, c"size")? {
               let view = self.at(found, index)?;
               if is_box(view)? {
                  return Ok(Some(view));
               }
               jni!(self.env, DeleteLocalRef, view);
            }
         }
         Ok(None)
      }
   }

   unsafe fn at(self, list: jobject, index: jint) -> Result<jobject, String> {
      // SAFETY: as the caller's.
      unsafe {
         self.object(list, c"get", signature!((int) -> OBJECT), &[jvalue {
            i: index,
         }])
      }
   }

   /// Whether `view`, an `EditText`, is on screen with exactly `text` in it.
   unsafe fn holds(self, view: jobject, text: &[u16]) -> Result<bool, String> {
      // SAFETY: as the caller's.
      unsafe {
         if !self.boolean(view, c"isAttachedToWindow")? {
            return Ok(false);
         }
         let draft = self.object(view, c"getText", signature!(() -> EDITABLE), &[])?;
         let len = self.int(draft, c"length")?;
         if usize::try_from(len) != Ok(text.len()) {
            return Ok(false);
         }
         let string = self.object(draft, c"toString", signature!(() -> STRING), &[])?;
         let mut units = vec![0_u16; text.len()];
         jni!(
            self.env,
            GetStringRegion,
            string,
            0,
            len,
            units.as_mut_ptr()
         );
         self.threw()?;
         Ok(units == text)
      }
   }

   unsafe fn density(self, paint: jobject) -> Result<f32, String> {
      // SAFETY: as the caller's. `density` is a public field of `TextPaint`.
      unsafe {
         let class = TEXT_PAINT.find(self.env)?;
         let field = jni!(
            self.env,
            GetFieldID,
            class,
            c"density".as_ptr(),
            c"F".as_ptr()
         );
         self.threw()?;
         let density = jni!(self.env, GetFloatField, paint, field);
         if density > 0.0 {
            Ok(density)
         } else {
            Err("the field has no density".to_owned())
         }
      }
   }

   fn threw(self) -> Result<(), String> {
      // SAFETY: `env` is this thread's.
      let thrown = unsafe { jvm::take_exception(self.env) };
      thrown.map_or(Ok(()), Err)
   }

   fn checked(self, object: jobject) -> Result<jobject, String> {
      self.threw()?;
      if object.is_null() {
         return Err("null from Java".to_owned());
      }
      Ok(object)
   }

   unsafe fn method(
      self,
      object: jobject,
      name: &CStr,
      signature: &CStr,
   ) -> Result<jmethodID, String> {
      // SAFETY: as the caller's.
      unsafe {
         let class: jclass = jni!(self.env, GetObjectClass, object);
         let method = jvm::method(self.env, class, name, signature);
         jni!(self.env, DeleteLocalRef, class);
         Ok(method?)
      }
   }

   unsafe fn maybe_object(
      self,
      object: jobject,
      name: &CStr,
      signature: &CStr,
      args: &[jvalue],
   ) -> Result<jobject, String> {
      // SAFETY: as the caller's, with `args` as `signature` says.
      unsafe {
         let method = self.method(object, name, signature)?;
         let out = jni!(self.env, CallObjectMethodA, object, method, args.as_ptr());
         self.threw()?;
         Ok(out)
      }
   }

   unsafe fn object(
      self,
      object: jobject,
      name: &CStr,
      signature: &CStr,
      args: &[jvalue],
   ) -> Result<jobject, String> {
      // SAFETY: as the caller's.
      let out = unsafe { self.maybe_object(object, name, signature, args)? };
      if out.is_null() {
         return Err(format!("no {}", name.to_string_lossy()));
      }
      Ok(out)
   }

   unsafe fn int_of(
      self,
      object: jobject,
      name: &CStr,
      signature: &CStr,
      args: &[jvalue],
   ) -> Result<jint, String> {
      // SAFETY: as the caller's, with `args` as `signature` says.
      unsafe {
         let method = self.method(object, name, signature)?;
         let out = jni!(self.env, CallIntMethodA, object, method, args.as_ptr());
         self.threw()?;
         Ok(out)
      }
   }

   unsafe fn int(self, object: jobject, name: &CStr) -> Result<jint, String> {
      // SAFETY: as the caller's.
      unsafe { self.int_of(object, name, signature!(() -> int), &[]) }
   }

   unsafe fn boolean(self, object: jobject, name: &CStr) -> Result<bool, String> {
      // SAFETY: as the caller's.
      unsafe {
         let method = self.method(object, name, signature!(() -> boolean))?;
         let out = jni!(self.env, CallBooleanMethodA, object, method, ptr::null());
         self.threw()?;
         Ok(out != JNI_FALSE)
      }
   }

   unsafe fn void(
      self,
      object: jobject,
      name: &CStr,
      signature: &CStr,
      args: &[jvalue],
   ) -> Result<(), String> {
      // SAFETY: as the caller's, with `args` as `signature` says.
      unsafe {
         let method = self.method(object, name, signature)?;
         jni!(self.env, CallVoidMethodA, object, method, args.as_ptr());
      }
      self.threw()
   }

   unsafe fn new_object(
      self,
      class: Class,
      signature: &CStr,
      args: &[jvalue],
   ) -> Result<jobject, String> {
      // SAFETY: as the caller's, with `args` as `signature` says.
      unsafe {
         let class = class.find(self.env)?;
         let new = jvm::method(self.env, class, c"<init>", signature)?;
         let object = jni!(self.env, NewObjectA, class, new, args.as_ptr());
         self.checked(object)
      }
   }
}

/// How a part of the draft breaks into lines.
#[derive(Clone, Copy)]
struct Rows {
   count: jint,
   /// Where the last line starts, and how wide it is in pixels.
   start: usize,
   last:  f32,
}

/// How the last line of a draft gets along with Send.
#[derive(Clone, Copy)]
enum Last {
   Fits,
   /// The one before it ends here, which leaves the last words for it.
   Ends(End),
   /// It has a single word that reaches Send.
   Full,
}

impl Last {
   const fn end(self) -> Option<End> {
      match self {
         Self::Ends(end) => Some(end),
         Self::Fits | Self::Full => None,
      }
   }
}

/// `ends` once the box has the width they are for. Before, the spaces would be
/// too wide for it.
fn placed(now: f32, wanted: f32, ends: Ends) -> Ends {
   if (now - wanted).abs() < 1.0 {
      ends
   } else {
      [None; 2]
   }
}

/// The draft as the field draws it.
struct Draft<'text> {
   java:    Java,
   copy:    jobject,
   paint:   jobject,
   view:    jobject,
   text:    &'text [u16],
   density: f32,
   /// How high a line is, in dp.
   row:     f32,
   /// How many lines the field shows, if that is known.
   most:    Option<jint>,
}

/// The functions are unsafe as those of [`Java`] are.
impl Draft<'_> {
   /// How the draft fits to `ask` and where its lines have to end for that,
   /// while a line of the field has `real` pixels.
   unsafe fn fit(&self, ask: &Ask, real: f32) -> Result<(Fit, Ends), String> {
      let px = |dp: f32| (dp - ask.now).mul_add(self.density, real);
      let text = self.text;
      // SAFETY: as the caller's.
      unsafe {
         let Some(beside) = ask.beside else {
            return self.apart(ask, px(ask.apart));
         };
         let width = px(beside.width);
         let first = px(beside.first);
         let newline = text.iter().position(|unit| *unit == u16::from(b'\n'));
         let paragraph = &text[..newline.unwrap_or(text.len())];
         let printed = paragraph
            .iter()
            .rposition(|unit| *unit != u16::from(b' '))
            .map_or(0, |last| last + 1);
         let taken = self.width(0, printed)?;
         if newline.is_none() && taken <= px(beside.line) {
            return Ok((Fit::Line, [None; 2]));
         }
         let (end, from) = if taken > first {
            let reached = self.first_end(paragraph.len(), first)?;
            let Some(space) = line_end(paragraph, reached) else {
               return self.apart(ask, px(ask.apart));
            };
            (Some(self.end(0, space, width)?), space + 1)
         } else {
            (None, 0)
         };
         let rows = self.rows(from, width)?;
         let above = jint::from(end.is_some());
         // The buttons have Send's place on the only line.
         let only = above + rows.count == 1;
         let (last, count) = self.last_end(rows, ask, width, only)?;
         let count = above + count;
         if self.most.is_some_and(|most| count > most) {
            return self.apart(ask, px(ask.apart));
         }
         let under = match (last, count) {
            (Last::Full, 1) => self.row + CLEAR_OF_BUTTONS,
            (Last::Full, _) => self.row + CLEAR_OF_LINE,
            (_, 2) => CLEAR_OF_BUTTONS,
            _ => CLEAR_OF_LINE,
         };
         let ends = placed(ask.now, beside.width, [end, last.end()]);
         Ok((Fit::Lines { under }, ends))
      }
   }

   /// How the draft fits into lines of `width` pixels apart from the buttons.
   unsafe fn apart(&self, ask: &Ask, width: f32) -> Result<(Fit, Ends), String> {
      // SAFETY: as the caller's.
      let (last, count) = unsafe {
         let rows = self.rows(0, width)?;
         self.last_end(rows, ask, width, false)?
      };
      // The lines of a draft that scrolls all pass by Send, which then has a
      // line of its own.
      let scrolls = self.most.is_some_and(|most| count > most);
      let (under, end) = match last {
         _ if scrolls => (self.row + CLEAR_OF_LINE, None),
         Last::Full => (self.row + CLEAR_OF_LINE, None),
         _ if count > 1 => (CLEAR_OF_LINE, last.end()),
         _ => (0.0, None),
      };
      Ok((
         Fit::Apart { under },
         placed(ask.now, ask.apart, [None, end]),
      ))
   }

   /// Has the last of `rows` end before Send, by putting its last words on a
   /// line more if it is `crowded` or reaches Send. Also how many lines that
   /// makes.
   unsafe fn last_end(
      &self,
      rows: Rows,
      ask: &Ask,
      width: f32,
      crowded: bool,
   ) -> Result<(Last, jint), String> {
      let room = ask.send.mul_add(-self.density, width);
      if !crowded && rows.last <= room {
         return Ok((Last::Fits, rows.count));
      }
      let line = &self.text[rows.start..];
      // SAFETY: as the caller's.
      unsafe {
         if let Some(space) = line_end(line, line.len()) {
            let space = rows.start + space;
            if self.width(space + 1, self.text.len())? <= room {
               let end = self.end(rows.start, space, width)?;
               return Ok((Last::Ends(end), rows.count + 1));
            }
         }
      }
      Ok((Last::Full, rows.count))
   }

   /// The end of a line of `width` pixels that starts at `from` and is to end
   /// at `space`.
   unsafe fn end(&self, from: usize, space: usize, width: f32) -> Result<End, String> {
      // SAFETY: as the caller's.
      let taken = unsafe { self.width(from, space)? };
      #[expect(clippy::cast_possible_truncation, reason = "a width on a screen")]
      let left = (width - taken).floor() as jint;
      Ok((java_index(space)?, left.max(1)))
   }

   /// How wide the characters `from..to` are on one line, in pixels.
   unsafe fn width(&self, from: usize, to: usize) -> Result<f32, String> {
      let args = [
         jvalue { l: self.copy },
         jvalue {
            i: java_index(from)?,
         },
         jvalue { i: java_index(to)? },
         jvalue { l: self.paint },
      ];
      let env = self.java.env;
      // SAFETY: as the caller's, with `args` as the signature says.
      unsafe {
         let class = LAYOUT.find(env)?;
         let method = jvm::static_method(
            env,
            class,
            c"getDesiredWidth",
            c"(Ljava/lang/CharSequence;IILandroid/text/TextPaint;)F",
         )?;
         let width = jni!(env, CallStaticFloatMethodA, class, method, args.as_ptr());
         self.java.threw()?;
         Ok(width)
      }
   }

   /// The characters `from..to` on lines of `width` pixels, broken as the field
   /// breaks them.
   unsafe fn layout(&self, from: usize, to: usize, width: f32) -> Result<jobject, String> {
      #[expect(clippy::cast_possible_truncation, reason = "a width on a screen")]
      let width = (width as jint).max(1);
      let args = [
         jvalue { l: self.copy },
         jvalue {
            i: java_index(from)?,
         },
         jvalue { i: java_index(to)? },
         jvalue { l: self.paint },
         jvalue { i: width },
      ];
      let java = self.java;
      // SAFETY: as the caller's, with `args` as the signature says.
      unsafe {
         let class = LAYOUT_BUILDER.find(java.env)?;
         let obtain = jvm::static_method(
            java.env,
            class,
            c"obtain",
            signature!((CHAR_SEQUENCE, int, int, TEXT_PAINT, int) -> LAYOUT_BUILDER),
         )?;
         let builder = jni!(
            java.env,
            CallStaticObjectMethodA,
            class,
            obtain,
            args.as_ptr()
         );
         let builder = java.checked(builder)?;
         for (get, set) in [
            (c"getBreakStrategy", c"setBreakStrategy"),
            (c"getHyphenationFrequency", c"setHyphenationFrequency"),
         ] {
            let same = java.int(self.view, get)?;
            java.object(builder, set, signature!((int) -> LAYOUT_BUILDER), &[
               jvalue { i: same },
            ])?;
         }
         java.object(builder, c"build", signature!(() -> STATIC_LAYOUT), &[])
      }
   }

   /// Where the first line of the characters `..to` ends with `width` pixels.
   unsafe fn first_end(&self, to: usize, width: f32) -> Result<usize, String> {
      // SAFETY: as the caller's.
      let end = unsafe {
         let layout = self.layout(0, to, width)?;
         self
            .java
            .int_of(layout, c"getLineEnd", signature!((int) -> int), &[jvalue {
               i: 0,
            }])?
      };
      usize::try_from(end).map_err(|err| err.to_string())
   }

   /// The characters `from..` on lines of `width` pixels.
   unsafe fn rows(&self, from: usize, width: f32) -> Result<Rows, String> {
      let java = self.java;
      // SAFETY: as the caller's.
      unsafe {
         let layout = self.layout(from, self.text.len(), width)?;
         let count = java.int(layout, c"getLineCount")?;
         let method = java.method(layout, c"getLineMax", c"(I)F")?;
         let last = jni!(
            java.env,
            CallFloatMethodA,
            layout,
            method,
            [jvalue { i: count - 1 }].as_ptr()
         );
         java.threw()?;
         let start = java.int_of(layout, c"getLineStart", signature!((int) -> int), &[
            jvalue { i: count - 1 },
         ])?;
         Ok(Rows {
            count,
            start: usize::try_from(start).map_err(|err| err.to_string())?,
            last,
         })
      }
   }
}

fn java_index(index: usize) -> Result<jint, String> {
   jint::try_from(index).map_err(|err| err.to_string())
}
