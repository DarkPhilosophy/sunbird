//! Audio attachments on Windows, which the Media Engine of Media Foundation
//! plays.
//!
//! Discord makes one engine for each player. Before it loads a file, an audio
//! effect goes into it that hands every sample on as it came and reads it on
//! the way. The engine may do without that effect, so what it cannot take
//! plays as ever and is not drawn. When a sample is heard is not told: it is
//! taken for heard as soon as those before it were.

use std::{
   ffi::c_void,
   ptr::null_mut,
   slice,
   sync::{
      Arc,
      Mutex,
      MutexGuard,
      Once,
      OnceLock,
      PoisonError,
      Weak,
      atomic::{
         AtomicU32,
         Ordering,
      },
   },
   thread,
};

use crate::{
   com::{
      Com,
      Guid,
      method,
      out,
      release,
   },
   visualizer::{
      Source,
      now,
   },
};

/// More letters than an address has.
const LONGEST: usize = 1 << 16;

type Result32 = i32;
type CreateInstance = unsafe extern "system" fn(Com, u32, Com, *mut Com) -> Result32;
type SetSource = unsafe extern "system" fn(Com, *const u16) -> Result32;
type SetStream = unsafe extern "system" fn(Com, Com, *const u16) -> Result32;
type Plain = unsafe extern "system" fn(Com) -> Result32;

/// The methods of `IMFMediaEngineClassFactory` and `IMFMediaEngineEx` that are
/// used, by their place.
const CREATE_INSTANCE: usize = 3;
const SET_SOURCE: usize = 6;
const IS_PAUSED: usize = 20;
const PLAY: usize = 32;
const PAUSE: usize = 33;
const SET_STREAM: usize = 45;
const INSERT_AUDIO_EFFECT: usize = 61;
const REMOVE_ALL_EFFECTS: usize = 62;

const FACTORY_CLASS: Guid = Guid(0xB443_92DA, 0x499B, 0x446B, [
   0xA4, 0xCB, 0x00, 0x5F, 0xEA, 0xD0, 0xE6, 0xD5,
]);
const FACTORY: Guid = Guid(0x4D64_5ACE, 0x26AA, 0x4688, [
   0x9B, 0xE1, 0xDF, 0x35, 0x16, 0x99, 0x0B, 0x93,
]);
const ENGINE: Guid = Guid(0x8301_5EAD, 0xB1E6, 0x40D0, [
   0xA9, 0x8A, 0x37, 0x14, 0x5F, 0xFE, 0x1A, 0xD1,
]);
const UNKNOWN: Guid = Guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
const TRANSFORM: Guid = Guid(0xBF94_C121, 0x5B05, 0x4E6F, [
   0x80, 0x00, 0xBA, 0x59, 0x89, 0x61, 0x41, 0x4D,
]);
/// `MF_MT_MAJOR_TYPE`, `MF_MT_SUBTYPE`, and what they are for sound, whose
/// subtypes differ in the first number.
const MAJOR: Guid = Guid(0x48EB_A18E, 0xF8C9, 0x4687, [
   0xBF, 0x11, 0x0A, 0x74, 0xC9, 0xF9, 0x6A, 0x8F,
]);
const SUBTYPE: Guid = Guid(0xF7E3_4C9A, 0x42E8, 0x4714, [
   0xB7, 0x4B, 0xCB, 0x29, 0xD7, 0x2C, 0x35, 0xE5,
]);
const AUDIO: Guid = audio(0x7364_7561);
const INTEGERS: Guid = audio(1);
const FLOATS: Guid = audio(3);
/// `MF_MT_AUDIO_NUM_CHANNELS`, `_SAMPLES_PER_SECOND` and `_BITS_PER_SAMPLE`.
const CHANNELS: Guid = Guid(0x37E4_8BF5, 0x645E, 0x4C5B, [
   0x89, 0xDE, 0xAD, 0xA9, 0xE2, 0x9B, 0x69, 0x6A,
]);
const RATE: Guid = Guid(0x5FAE_EAE7, 0x0290, 0x4C31, [
   0x9E, 0x8A, 0xC5, 0x34, 0xF6, 0x8D, 0x9D, 0xBA,
]);
const BITS: Guid = Guid(0xF2DE_B57F, 0x40FA, 0x4764, [
   0xAA, 0x33, 0xED, 0x4F, 0x2D, 0x1F, 0xF6, 0x69,
]);

const OK: Result32 = 0;
const NOT_IMPLEMENTED: Result32 = 0x8000_4001_u32.cast_signed();
const NO_INTERFACE: Result32 = 0x8000_4002_u32.cast_signed();
const BAD_POINTER: Result32 = 0x8000_4003_u32.cast_signed();
const BAD_ARGUMENT: Result32 = 0x8007_0057_u32.cast_signed();
const BAD_STREAM: Result32 = 0xC00D_36B3_u32.cast_signed();
const BAD_TYPE: Result32 = 0xC00D_36B4_u32.cast_signed();
const FULL: Result32 = 0xC00D_36B5_u32.cast_signed();
const NO_MORE_TYPES: Result32 = 0xC00D_36B9_u32.cast_signed();
const NO_TYPE_YET: Result32 = 0xC00D_6D60_u32.cast_signed();
const EMPTY: Result32 = 0xC00D_6D72_u32.cast_signed();

const fn audio(kind: u32) -> Guid {
   Guid(kind, 0, 0x10, [0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71])
}

#[link(name = "ole32")]
unsafe extern "system" {
   fn CoInitializeEx(reserved: *mut c_void, threads: u32) -> Result32;
   fn CoCreateInstance(
      class: *const Guid,
      outer: Com,
      context: u32,
      interface: *const Guid,
      object: *mut Com,
   ) -> Result32;
}

/// Discord's calls, before they were taken.
struct Originals {
   set_source: SetSource,
   set_stream: SetStream,
   play:       Plain,
   pause:      Plain,
}

static CREATE: OnceLock<CreateInstance> = OnceLock::new();
static ORIGINALS: OnceLock<Originals> = OnceLock::new();
/// The engines with an effect in, whose address may be that of a later one.
static TAPS: Mutex<Vec<(usize, Weak<Source>)>> = Mutex::new(Vec::new());

fn taps() -> MutexGuard<'static, Vec<(usize, Weak<Source>)>> {
   TAPS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Has the engines Discord makes from now on read, once.
pub fn install() {
   static ONCE: Once = Once::new();
   ONCE.call_once(|| {
      // COM is set up for each thread, and Discord's own have their own way.
      let hook = || {
         if let Err(err) = hook_factory() {
            log::warn!("players: {err}, files are not drawn");
         }
      };
      if let Err(err) = thread::Builder::new()
         .name("sunbird-players".into())
         .spawn(hook)
      {
         log::warn!("players: {err}, files are not drawn");
      }
   });
}

fn hook_factory() -> Result<(), String> {
   // SAFETY: a thread of its own, and a factory that is never released, so
   // its library stays loaded. Every factory shares the vtable, whose slot is
   // an aligned word, and `CREATE` is set before the detour can run.
   unsafe {
      // Multithreaded, as is the factory.
      CoInitializeEx(null_mut(), 0);
      let factory = out("the Media Engine's factory", |object| {
         CoCreateInstance(&FACTORY_CLASS, null_mut(), 1, &FACTORY, object)
      })?;
      let _ = CREATE.set(method(factory, CREATE_INSTANCE));
      swap(factory, &[(CREATE_INSTANCE, create_instance as *const ())])
   }
}

/// Puts `detours` into the vtable of `object`.
///
/// # Safety
/// `object` is live, and each detour has the signature of the method in its
/// place and calls that.
unsafe fn swap(object: Com, detours: &[(usize, *const ())]) -> Result<(), String> {
   let writes = detours
      .iter()
      // SAFETY: a place in the object's own vtable.
      .map(|&(index, detour)| (unsafe { (*object).add(index) } as usize, detour as usize))
      .collect::<Vec<_>>();
   // SAFETY: aligned words of a loaded library, and either value works.
   unsafe { phoenix_hook::image::swap_words(&writes) }
      .map(drop)
      .map_err(|err| err.to_string())
}

/// `IMFMediaEngineClassFactory::CreateInstance`.
unsafe extern "system" fn create_instance(
   this: Com,
   flags: u32,
   attributes: Com,
   engine: *mut Com,
) -> Result32 {
   // SAFETY: the caller's own arguments.
   let made = unsafe { CREATE.wait()(this, flags, attributes, engine) };
   if made >= 0 {
      static ONCE: Once = Once::new();
      // SAFETY: a successful call wrote a live engine.
      ONCE.call_once(|| {
         match unsafe { hook_engine(*engine) } {
            Ok(()) => log::info!("players: reading files from the Media Engine"),
            Err(err) => log::warn!("players: {err}, files are not drawn"),
         }
      });
   }
   made
}

/// # Safety
/// `engine` is a live `IMFMediaEngine`.
unsafe fn hook_engine(engine: Com) -> Result<(), String> {
   // SAFETY: slot 0 of every COM vtable is `QueryInterface`, and the others
   // are those of `IMFMediaEngineEx`. `ORIGINALS` is set before any detour can
   // run.
   unsafe {
      let query: unsafe extern "system" fn(Com, *const Guid, *mut Com) -> Result32 =
         method(engine, 0);
      let ex = out("the engine's later interface", |object| {
         query(engine, &ENGINE, object)
      })?;
      let same = *ex == *engine;
      let _ = ORIGINALS.set(Originals {
         set_source: method(ex, SET_SOURCE),
         set_stream: method(ex, SET_STREAM),
         play:       method(ex, PLAY),
         pause:      method(ex, PAUSE),
      });
      let swapped = if same {
         swap(ex, &[
            (SET_SOURCE, set_source as *const ()),
            (SET_STREAM, set_stream as *const ()),
            (PLAY, play as *const ()),
            (PAUSE, pause as *const ()),
         ])
      } else {
         Err("the engine has two vtables".into())
      };
      release(ex);
      swapped
   }
}

/// `IMFMediaEngine::SetSource`.
unsafe extern "system" fn set_source(this: Com, url: *const u16) -> Result32 {
   // SAFETY: the caller's live engine and its string.
   unsafe {
      tap(this, url);
      (ORIGINALS.wait().set_source)(this, url)
   }
}

/// `IMFMediaEngineEx::SetSourceFromByteStream`.
unsafe extern "system" fn set_stream(this: Com, stream: Com, url: *const u16) -> Result32 {
   // SAFETY: as above.
   unsafe {
      tap(this, url);
      (ORIGINALS.wait().set_stream)(this, stream, url)
   }
}

/// `IMFMediaEngine::Play`.
unsafe extern "system" fn play(this: Com) -> Result32 {
   // SAFETY: the caller's own argument.
   let done = unsafe { (ORIGINALS.wait().play)(this) };
   if let Some(source) = tapped(this) {
      source.resume(now());
   }
   done
}

/// `IMFMediaEngine::Pause`.
unsafe extern "system" fn pause(this: Com) -> Result32 {
   if let Some(source) = tapped(this) {
      source.pause(now());
   }
   // SAFETY: the caller's own argument.
   unsafe { (ORIGINALS.wait().pause)(this) }
}

fn tapped(engine: Com) -> Option<Arc<Source>> {
   let is = |&&(known, _): &&(usize, Weak<Source>)| known == engine as usize;
   taps()
      .iter()
      .find(is)
      .and_then(|(_, source)| source.upgrade())
}

/// Puts an effect into `engine`, which is about to load the file at `url`, in
/// place of that for the file before.
///
/// # Safety
/// `engine` is a live `IMFMediaEngineEx`, and `url` null or NUL-terminated.
unsafe fn tap(engine: Com, url: *const u16) {
   // Nothing stays locked while the engine is called, which may call back.
   let mut all = taps();
   let before = all.iter().position(|&(known, _)| known == engine as usize);
   let before = before.map(|at| all.swap_remove(at));
   all.retain(|(_, source)| source.strong_count() > 0);
   drop(all);
   if before.is_some() {
      // SAFETY: a live engine.
      unsafe { method::<Plain>(engine, REMOVE_ALL_EFFECTS)(engine) };
   }
   if !super::wanted() || url.is_null() {
      return;
   }
   // SAFETY: the caller's string, which is read up to its end.
   let ends = (0..LONGEST).find(|&at| unsafe { *url.add(at) } == 0);
   // SAFETY: as above.
   let url = ends.map(|ends| unsafe { slice::from_raw_parts(url, ends) });
   let Some(id) = url.and_then(|url| super::attachment(&String::from_utf16_lossy(url))) else {
      return;
   };
   let source = super::open(id);
   taps().push((engine as usize, Arc::downgrade(&source)));
   let effect = Effect::feeding(&source);
   // SAFETY: a live engine and effect, whose reference is dropped once the
   // engine has its own. The last to go closes the source.
   let put = unsafe {
      if method::<Plain>(engine, IS_PAUSED)(engine) != 0 {
         source.pause(now());
      }
      let insert: unsafe extern "system" fn(Com, Com, i32) -> Result32 =
         method(engine, INSERT_AUDIO_EFFECT);
      let put = insert(engine, effect, 1);
      release(effect);
      put
   };
   if put < 0 {
      log::warn!("players: the engine takes no effect: {put:#x}");
   }
}

/// How the samples come that an effect is given.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Shape {
   floats:   bool,
   channels: u32,
   rate:     u32,
}

/// The types an effect was given, each a reference of its own or null.
struct Types {
   input:  Com,
   output: Com,
   shape:  Option<Shape>,
}

// SAFETY: a type may be used from any thread, as all of Media Foundation is.
unsafe impl Send for Types {}

/// An `IMFTransform` that changes nothing.
#[repr(C)]
struct Effect {
   methods: *const Methods,
   count:   AtomicU32,
   source:  Arc<Source>,
   types:   Mutex<Types>,
   /// The sample on its way through, or null.
   held:    Mutex<Held>,
}

struct Held(Com);

// SAFETY: as for `Types`.
unsafe impl Send for Held {}

/// `MFT_OUTPUT_DATA_BUFFER`.
#[repr(C)]
struct Output {
   stream: u32,
   sample: Com,
   status: u32,
   events: Com,
}

type Nothing = unsafe extern "system" fn() -> Result32;

/// The vtable of an `IMFTransform`. What takes other arguments and is not
/// implemented is [`nothing`]: the caller of a method cleans up after it.
#[repr(C)]
struct Methods {
   query:            unsafe extern "system" fn(Com, *const Guid, *mut Com) -> Result32,
   add_ref:          unsafe extern "system" fn(&Effect) -> u32,
   release:          unsafe extern "system" fn(*mut Effect) -> u32,
   stream_limits:
      unsafe extern "system" fn(Com, *mut u32, *mut u32, *mut u32, *mut u32) -> Result32,
   stream_count:     unsafe extern "system" fn(Com, *mut u32, *mut u32) -> Result32,
   stream_ids:       Nothing,
   input_info:       unsafe extern "system" fn(Com, u32, *mut [u64; 3]) -> Result32,
   output_info:      unsafe extern "system" fn(Com, u32, *mut [u32; 3]) -> Result32,
   attributes:       [Nothing; 3],
   delete_input:     Nothing,
   add_inputs:       Nothing,
   input_available:  Nothing,
   output_available: unsafe extern "system" fn(&Effect, u32, u32, *mut Com) -> Result32,
   set_input:        unsafe extern "system" fn(&Effect, u32, Com, u32) -> Result32,
   set_output:       unsafe extern "system" fn(&Effect, u32, Com, u32) -> Result32,
   input:            unsafe extern "system" fn(&Effect, u32, *mut Com) -> Result32,
   output:           unsafe extern "system" fn(&Effect, u32, *mut Com) -> Result32,
   input_status:     unsafe extern "system" fn(&Effect, u32, *mut u32) -> Result32,
   output_status:    unsafe extern "system" fn(&Effect, *mut u32) -> Result32,
   bounds:           Nothing,
   event:            Nothing,
   message:          unsafe extern "system" fn(&Effect, u32, usize) -> Result32,
   take:             unsafe extern "system" fn(&Effect, u32, Com, u32) -> Result32,
   give: unsafe extern "system" fn(&Effect, u32, u32, *mut Output, *mut u32) -> Result32,
}

static METHODS: Methods = Methods {
   query:            Effect::query,
   add_ref:          Effect::add_ref,
   release:          Effect::release,
   stream_limits:    Effect::stream_limits,
   stream_count:     Effect::stream_count,
   stream_ids:       nothing,
   input_info:       Effect::input_info,
   output_info:      Effect::output_info,
   attributes:       [nothing; 3],
   delete_input:     nothing,
   add_inputs:       nothing,
   input_available:  nothing,
   output_available: Effect::output_available,
   set_input:        Effect::set_input,
   set_output:       Effect::set_output,
   input:            Effect::input,
   output:           Effect::output,
   input_status:     Effect::input_status,
   output_status:    Effect::output_status,
   bounds:           nothing,
   event:            nothing,
   message:          Effect::message,
   take:             Effect::take,
   give:             Effect::give,
};

/// Any method an effect may leave out.
const unsafe extern "system" fn nothing() -> Result32 {
   NOT_IMPLEMENTED
}

/// Takes another reference to `object`, unless that is null.
///
/// # Safety
/// `object` is null or a live COM object.
unsafe fn another(object: Com) -> Com {
   if !object.is_null() {
      // SAFETY: `IUnknown::AddRef` is slot 1 of every COM vtable.
      unsafe { method::<unsafe extern "system" fn(Com) -> u32>(object, 1)(object) };
   }
   object
}

/// Puts `object` in `place` and drops what was there.
///
/// # Safety
/// Both are null or references that are owned.
unsafe fn replace(place: &mut Com, object: Com) {
   let before = std::mem::replace(place, object);
   if !before.is_null() {
      // SAFETY: the reference `place` had.
      unsafe { release(before) };
   }
}

/// What samples of `kind` are like, None if they cannot be read.
///
/// # Safety
/// `kind` is a live `IMFMediaType`.
unsafe fn shape(kind: Com) -> Option<Shape> {
   // SAFETY: slots 7 and 10 of `IMFAttributes` are `GetUINT32` and `GetGUID`.
   unsafe {
      let number = |key: &Guid| {
         let get: unsafe extern "system" fn(Com, *const Guid, *mut u32) -> Result32 =
            method(kind, 7);
         let mut value = 0;
         (get(kind, key, &raw mut value) >= 0).then_some(value)
      };
      let name = |key: &Guid| {
         let get: unsafe extern "system" fn(Com, *const Guid, *mut Guid) -> Result32 =
            method(kind, 10);
         let mut value = Guid(0, 0, 0, [0; 8]);
         (get(kind, key, &raw mut value) >= 0).then_some(value)
      };
      let (major, subtype) = (name(&MAJOR)?, name(&SUBTYPE)?);
      let floats = match (subtype, number(&BITS)?) {
         (FLOATS, 32) => true,
         (INTEGERS, 16) => false,
         _ => return None,
      };
      let shape = Shape {
         floats,
         channels: number(&CHANNELS)?,
         rate: number(&RATE)?,
      };
      (major == AUDIO).then_some(shape)
   }
}

impl Effect {
   /// One for `source`, with a reference for the caller.
   fn feeding(source: &Arc<Source>) -> Com {
      Box::into_raw(Box::new(Self {
         methods: &raw const METHODS,
         count:   AtomicU32::new(1),
         source:  Arc::clone(source),
         types:   Mutex::new(Types {
            input:  null_mut(),
            output: null_mut(),
            shape:  None,
         }),
         held:    Mutex::new(Held(null_mut())),
      }))
      .cast()
   }

   fn types(&self) -> MutexGuard<'_, Types> {
      self.types.lock().unwrap_or_else(PoisonError::into_inner)
   }

   fn held(&self) -> MutexGuard<'_, Held> {
      self.held.lock().unwrap_or_else(PoisonError::into_inner)
   }

   unsafe extern "system" fn query(this: Com, id: *const Guid, object: *mut Com) -> Result32 {
      if object.is_null() || id.is_null() {
         return BAD_POINTER;
      }
      // SAFETY: the caller's pointers, checked above, and this effect.
      unsafe {
         let known = *id == UNKNOWN || *id == TRANSFORM;
         *object = if known { another(this) } else { null_mut() };
         if known { OK } else { NO_INTERFACE }
      }
   }

   unsafe extern "system" fn add_ref(&self) -> u32 {
      self.count.fetch_add(1, Ordering::Relaxed) + 1
   }

   unsafe extern "system" fn release(this: *mut Self) -> u32 {
      // SAFETY: the caller has a reference, so it is live until this one goes.
      let left = unsafe { (*this).count.fetch_sub(1, Ordering::AcqRel) } - 1;
      if left == 0 {
         // SAFETY: the box `feeding` made, which nothing refers to any more.
         drop(unsafe { Box::from_raw(this) });
      }
      left
   }

   unsafe extern "system" fn stream_limits(
      _: Com,
      least_in: *mut u32,
      most_in: *mut u32,
      least_out: *mut u32,
      most_out: *mut u32,
   ) -> Result32 {
      for limit in [least_in, most_in, least_out, most_out] {
         // SAFETY: the caller's pointers, null or room for a number.
         if let Some(limit) = unsafe { limit.as_mut() } {
            *limit = 1;
         }
      }
      OK
   }

   unsafe extern "system" fn stream_count(_: Com, input: *mut u32, output: *mut u32) -> Result32 {
      // SAFETY: as above.
      for count in [input, output] {
         if let Some(count) = unsafe { count.as_mut() } {
            *count = 1;
         }
      }
      OK
   }

   /// `MFT_INPUT_STREAM_INFO`: nothing is asked for.
   const unsafe extern "system" fn input_info(
      _: Com,
      stream: u32,
      info: *mut [u64; 3],
   ) -> Result32 {
      // SAFETY: the caller's pointer, null or room for the struct.
      match unsafe { info.as_mut() } {
         _ if stream != 0 => BAD_STREAM,
         None => BAD_POINTER,
         Some(info) => {
            *info = [0; 3];
            OK
         },
      }
   }

   /// `MFT_OUTPUT_STREAM_INFO`: it gives samples of its own, those it got.
   const unsafe extern "system" fn output_info(
      _: Com,
      stream: u32,
      info: *mut [u32; 3],
   ) -> Result32 {
      const PROVIDES_SAMPLES: u32 = 0x100;
      const WHOLE_SAMPLES: u32 = 1;
      // SAFETY: as above.
      match unsafe { info.as_mut() } {
         _ if stream != 0 => BAD_STREAM,
         None => BAD_POINTER,
         Some(info) => {
            *info = [PROVIDES_SAMPLES | WHOLE_SAMPLES, 0, 0];
            OK
         },
      }
   }

   /// It gives what it gets.
   unsafe extern "system" fn output_available(
      &self,
      stream: u32,
      nth: u32,
      kind: *mut Com,
   ) -> Result32 {
      if nth > 0 {
         return NO_MORE_TYPES;
      }
      // SAFETY: the caller's own arguments.
      unsafe { self.input(stream, kind) }
   }

   unsafe extern "system" fn set_input(&self, stream: u32, kind: Com, flags: u32) -> Result32 {
      // SAFETY: the caller's type, null or live.
      let shape = unsafe { (!kind.is_null()).then(|| shape(kind)).flatten() };
      if stream != 0 {
         return BAD_STREAM;
      }
      if shape.is_none() && !kind.is_null() {
         return BAD_TYPE;
      }
      if flags & 1 == 0 {
         let mut types = self.types();
         if types.shape != shape {
            // SAFETY: the reference it had.
            unsafe { replace(&mut types.output, null_mut()) };
         }
         types.shape = shape;
         // SAFETY: the reference it had, and one more to the caller's type.
         unsafe { replace(&mut types.input, another(kind)) };
      }
      OK
   }

   unsafe extern "system" fn set_output(&self, stream: u32, kind: Com, flags: u32) -> Result32 {
      if stream != 0 {
         return BAD_STREAM;
      }
      let mut types = self.types();
      if types.input.is_null() {
         return NO_TYPE_YET;
      }
      // SAFETY: the caller's type, null or live.
      if !kind.is_null() && unsafe { shape(kind) } != types.shape {
         return BAD_TYPE;
      }
      if flags & 1 == 0 {
         // SAFETY: the reference it had, and one more to the caller's type.
         unsafe { replace(&mut types.output, another(kind)) };
      }
      OK
   }

   /// Hands out one of its types.
   ///
   /// # Safety
   /// `out` is null or has room for a pointer.
   unsafe fn tell(&self, stream: u32, out: *mut Com, which: fn(&Types) -> Com) -> Result32 {
      if stream != 0 {
         return BAD_STREAM;
      }
      if out.is_null() {
         return BAD_POINTER;
      }
      let kind = which(&self.types());
      // SAFETY: checked above, and a type it has a reference to.
      unsafe { *out = another(kind) };
      if kind.is_null() { NO_TYPE_YET } else { OK }
   }

   unsafe extern "system" fn input(&self, stream: u32, kind: *mut Com) -> Result32 {
      // SAFETY: the caller's own arguments.
      unsafe { self.tell(stream, kind, |types| types.input) }
   }

   unsafe extern "system" fn output(&self, stream: u32, kind: *mut Com) -> Result32 {
      // SAFETY: as above.
      unsafe { self.tell(stream, kind, |types| types.output) }
   }

   unsafe extern "system" fn input_status(&self, stream: u32, status: *mut u32) -> Result32 {
      // SAFETY: the caller's pointer, null or room for a number.
      match unsafe { status.as_mut() } {
         _ if stream != 0 => BAD_STREAM,
         None => BAD_POINTER,
         Some(status) => {
            *status = u32::from(self.held().0.is_null());
            OK
         },
      }
   }

   unsafe extern "system" fn output_status(&self, status: *mut u32) -> Result32 {
      // SAFETY: as above.
      unsafe { status.as_mut() }.map_or(BAD_POINTER, |status| {
         *status = u32::from(!self.held().0.is_null());
         OK
      })
   }

   /// `MFT_MESSAGE_COMMAND_FLUSH`, `_COMMAND_DRAIN` and `_NOTIFY_END_OF_STREAM`
   /// are those that matter here.
   unsafe extern "system" fn message(&self, message: u32, _: usize) -> Result32 {
      match message {
         0 => {
            // SAFETY: the reference it had.
            unsafe { replace(&mut self.held().0, null_mut()) };
            self.source.flush();
         },
         1 | 0x1000_0002 => self.source.end(),
         _ => {},
      }
      OK
   }

   unsafe extern "system" fn take(&self, stream: u32, sample: Com, _: u32) -> Result32 {
      if stream != 0 {
         return BAD_STREAM;
      }
      if sample.is_null() {
         return BAD_POINTER;
      }
      let shape = {
         let types = self.types();
         types.shape.filter(|_| !types.output.is_null())
      };
      let Some(shape) = shape else {
         return NO_TYPE_YET;
      };
      {
         let mut held = self.held();
         if !held.0.is_null() {
            return FULL;
         }
         // SAFETY: the caller's live sample.
         held.0 = unsafe { another(sample) };
      }
      if super::wanted() {
         // SAFETY: as above, of the type it was told.
         unsafe { self.read(sample, shape) };
      }
      OK
   }

   unsafe extern "system" fn give(
      &self,
      _: u32,
      count: u32,
      outputs: *mut Output,
      status: *mut u32,
   ) -> Result32 {
      // SAFETY: the caller's pointers, null or room for `count` and one.
      let (output, status) = unsafe { (outputs.as_mut(), status.as_mut()) };
      let (Some(output), 1) = (output, count) else {
         return BAD_ARGUMENT;
      };
      let sample = std::mem::replace(&mut self.held().0, null_mut());
      if sample.is_null() {
         return EMPTY;
      }
      // The reference it had is the caller's now.
      output.sample = sample;
      output.status = 0;
      if let Some(status) = status {
         *status = 0;
      }
      OK
   }

   /// Feeds what `sample` holds to the source.
   ///
   /// # Safety
   /// `sample` is a live `IMFSample` whose samples are of `shape`.
   unsafe fn read(&self, sample: Com, shape: Shape) {
      let mut buffer = null_mut();
      let (mut data, mut len) = (null_mut::<u8>(), 0);
      // SAFETY: slot 41 of `IMFSample` is `ConvertToContiguousBuffer`, which
      // writes a reference to the one buffer it has then, and slots 3 and 4 of
      // that are `Lock` and `Unlock`, between which its bytes stay.
      unsafe {
         let contiguous: unsafe extern "system" fn(Com, *mut Com) -> Result32 = method(sample, 41);
         if contiguous(sample, &raw mut buffer) < 0 || buffer.is_null() {
            return;
         }
         let lock: unsafe extern "system" fn(Com, *mut *mut u8, *mut u32, *mut u32) -> Result32 =
            method(buffer, 3);
         if lock(buffer, &raw mut data, null_mut(), &raw mut len) >= 0 {
            if !data.is_null() {
               self.feed(slice::from_raw_parts(data, len as usize), shape);
            }
            method::<Plain>(buffer, 4)(buffer);
         }
         release(buffer);
      }
   }

   fn feed(&self, bytes: &[u8], shape: Shape) {
      let channels = u16::try_from(shape.channels).unwrap_or(0);
      let plays = if shape.floats {
         let samples = bytes
            .as_chunks()
            .0
            .iter()
            .map(|&four| f32::from_le_bytes(four));
         self
            .source
            .queue(samples, channels, shape.rate, now(), None)
      } else {
         let samples = bytes
            .as_chunks()
            .0
            .iter()
            .map(|&two| i16::from_le_bytes(two));
         let samples = samples.map(|sample| f32::from(sample) / 32_768.0);
         self
            .source
            .queue(samples, channels, shape.rate, now(), None)
      };
      if plays {
         // A pause is told by the engine, so what is queued plays out.
         self.source.end();
      }
   }
}

impl Drop for Effect {
   fn drop(&mut self) {
      let mut types = self.types();
      // SAFETY: the references it had.
      unsafe {
         replace(&mut types.input, null_mut());
         replace(&mut types.output, null_mut());
         replace(&mut self.held().0, null_mut());
      }
      drop(types);
      super::close(&self.source);
   }
}
