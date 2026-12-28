//! Work on Android's main thread, which owns every view.
//!
//! Only an object with a `run` method can be handed to that thread, and neither
//! Android nor Discord has one that calls into this library. So [`dex`] writes
//! the smallest class that does:
//!
//! ```java
//! package app.sunbird;
//! public final class Task implements Runnable {
//!    public native void run();
//! }
//! ```

use std::{
   ffi::c_void,
   panic::catch_unwind,
   ptr,
   sync::OnceLock,
};

use jni_sys::{
   JNI_OK,
   JNIEnv,
   JNINativeMethod,
   jmethodID,
   jobject,
   jvalue,
};

use crate::jvm::{
   self,
   CLASS,
   CLASS_LOADER,
   Class,
   STRING,
   class,
   clear_exception,
   jni,
   method,
   signature,
};

const TASK: &str = "app.sunbird.Task";
const RUNNABLE: Class = class!(java::lang::Runnable);
const HANDLER: Class = class!(android::os::Handler);
const LOOPER: Class = class!(android::os::Looper);
const BYTE_BUFFER: Class = class!(java::nio::ByteBuffer);
const DEX_LOADER: Class = class!(dalvik::system::InMemoryDexClassLoader);

/// The task, the main thread's handler and the two of its methods in use.
struct Main {
   work:   fn(),
   task:   jobject,
   to:     jobject,
   post:   jmethodID,
   remove: jmethodID,
}

// SAFETY: the objects are global references and the ids belong to a class of
// the boot class loader. Every thread may use both.
unsafe impl Send for Main {}
// SAFETY: as above, and a `Handler` is made to be shared.
unsafe impl Sync for Main {}

static MAIN: OnceLock<Main> = OnceLock::new();

/// Makes `work` what [`run_in`] runs.
pub fn install(work: fn()) -> Result<(), String> {
   if MAIN.get().is_some() {
      return Ok(());
   }
   let env = jvm::env().ok_or("no JNI env")?;
   // SAFETY: `env` is this thread's, and every local reference goes with the
   // frame.
   let main = unsafe {
      if jni!(env, PushLocalFrame, 32) != 0 {
         clear_exception(env);
         return Err("out of local references".to_owned());
      }
      let main = prepare(env, work);
      let thrown = jvm::take_exception(env);
      jni!(env, PopLocalFrame, ptr::null_mut());
      main.map_err(|err| thrown.unwrap_or(err))?
   };
   let _ = MAIN.set(main);
   Ok(())
}

/// Runs the installed work on the main thread in `millis`, once however often
/// it was asked for before.
pub fn run_in(millis: i64) {
   let (Some(main), Some(env)) = (MAIN.get(), jvm::env()) else {
      return;
   };
   // SAFETY: `env` is this thread's, `Main` holds live objects, and the
   // arguments are those of `removeCallbacks(Runnable)` and
   // `postDelayed(Runnable, long)`.
   unsafe {
      let task = jvalue { l: main.task };
      jni!(env, CallVoidMethodA, main.to, main.remove, [task].as_ptr());
      jni!(
         env,
         CallBooleanMethodA,
         main.to,
         main.post,
         [task, jvalue { j: millis }].as_ptr()
      );
      clear_exception(env);
   }
}

unsafe extern "system" fn run(_env: *mut JNIEnv, _task: jobject) {
   if let Some(main) = MAIN.get()
      && catch_unwind(main.work).is_err()
   {
      log::error!("main thread: the work panicked");
   }
}

fn made(object: jobject, what: &str) -> Result<jobject, String> {
   if object.is_null() {
      return Err(format!("no {what}"));
   }
   Ok(object)
}

/// # Safety
///
/// `env` is the current thread's `JNIEnv`.
unsafe fn prepare(env: *mut JNIEnv, work: fn()) -> Result<Main, String> {
   // SAFETY: forwarded from the caller. The arguments are those the signatures
   // name, and every object is checked before it is used.
   unsafe {
      let task = task(env)?;
      let looper_class = LOOPER.find(env)?;
      let main_looper = jvm::static_method(
         env,
         looper_class,
         c"getMainLooper",
         signature!(() -> LOOPER),
      )?;
      let looper = jni!(
         env,
         CallStaticObjectMethodA,
         looper_class,
         main_looper,
         ptr::null()
      );
      let looper = made(looper, "main looper")?;
      let handler_class = HANDLER.find(env)?;
      let new = method(env, handler_class, c"<init>", signature!((LOOPER) -> void))?;
      let handler = jni!(
         env,
         NewObjectA,
         handler_class,
         new,
         [jvalue { l: looper }].as_ptr()
      );
      let handler = made(handler, "handler")?;
      Ok(Main {
         work,
         post: method(
            env,
            handler_class,
            c"postDelayed",
            signature!((RUNNABLE, long) -> boolean),
         )?,
         remove: method(
            env,
            handler_class,
            c"removeCallbacks",
            signature!((RUNNABLE) -> void),
         )?,
         task: made(jni!(env, NewGlobalRef, task), "reference")?,
         to: made(jni!(env, NewGlobalRef, handler), "reference")?,
      })
   }
}

/// An object of the class above, whose `run` is [`run`].
///
/// # Safety
///
/// As [`prepare`].
unsafe fn task(env: *mut JNIEnv) -> Result<jobject, String> {
   // Android maps a copy, but nothing says when.
   let dex = Vec::leak(dex());
   let size = i64::try_from(dex.len()).map_err(|err| err.to_string())?;
   let name = TASK.encode_utf16().collect::<Vec<_>>();
   let chars = i32::try_from(name.len()).map_err(|err| err.to_string())?;
   let entry = JNINativeMethod {
      name:      c"run".as_ptr().cast_mut(),
      signature: c"()V".as_ptr().cast_mut(),
      fnPtr:     (run as *const ()).cast_mut().cast(),
   };
   // SAFETY: forwarded from the caller. The arguments are those the signatures
   // name, every object is checked before it is used, and `run` is what the
   // class declares.
   unsafe {
      let buffer = jni!(
         env,
         NewDirectByteBuffer,
         dex.as_mut_ptr().cast::<c_void>(),
         size
      );
      let buffer = made(buffer, "buffer")?;
      let loader_class = DEX_LOADER.find(env)?;
      let new = method(
         env,
         loader_class,
         c"<init>",
         signature!((BYTE_BUFFER, CLASS_LOADER) -> void),
      )?;
      let args = [jvalue { l: buffer }, jvalue { l: ptr::null_mut() }];
      let loader = jni!(env, NewObjectA, loader_class, new, args.as_ptr());
      let loader = made(loader, "class loader")?;
      let load = method(
         env,
         loader_class,
         c"loadClass",
         signature!((STRING) -> CLASS),
      )?;
      let name = made(jni!(env, NewString, name.as_ptr(), chars), "name")?;
      let class = jni!(
         env,
         CallObjectMethodA,
         loader,
         load,
         [jvalue { l: name }].as_ptr()
      );
      let class = made(class, "task class")?;
      if jni!(env, RegisterNatives, class, &raw const entry, 1) != JNI_OK {
         return Err("RegisterNatives failed".to_owned());
      }
      // It has no constructor to call.
      made(jni!(env, AllocObject, class), "task")
   }
}

/// Where each part of [`dex`] starts.
const STRINGS: u32 = 0x70;
const TYPES: u32 = STRINGS + 5 * 4;
const PROTOTYPE: u32 = TYPES + 4 * 4;
const METHOD: u32 = PROTOTYPE + 12;
const DEFINITION: u32 = METHOD + 8;
const DATA: u32 = DEFINITION + 32;

/// The class above, in Android's
/// [format](https://source.android.com/docs/core/runtime/dex-format).
fn dex() -> Vec<u8> {
   /// For an index: there is none.
   const NONE: u32 = u32::MAX;
   const PUBLIC_FINAL: u32 = 0x11;
   /// Sorted, as the format wants them. The first four are also the types.
   const NAMES: [&str; 5] = [
      "Lapp/sunbird/Task;",
      "Ljava/lang/Object;",
      "Ljava/lang/Runnable;",
      "V",
      "run",
   ];

   // The one interface, by its type.
   let mut data = words(&[1, 2]);
   let members = DATA + len(&data);
   // No fields and no direct methods, but one virtual one: the first of all,
   // public and native, without code.
   data.extend([0, 0, 0, 1, 0, 0x81, 0x02, 0]);
   let names = NAMES.map(|name| {
      let start = DATA + len(&data);
      data.push(u8::try_from(name.len()).unwrap_or(0));
      data.extend(name.as_bytes());
      data.push(0);
      start
   });
   data.resize(data.len().next_multiple_of(4), 0);
   let map = DATA + len(&data);
   let parts = [
      [0x0000, 1, 0],
      [0x0001, 5, STRINGS],
      [0x0002, 4, TYPES],
      [0x0003, 1, PROTOTYPE],
      [0x0005, 1, METHOD],
      [0x0006, 1, DEFINITION],
      [0x1001, 1, DATA],
      [0x2000, 1, members],
      [0x2002, 5, names[0]],
      [0x1000, 1, map],
   ];
   data.extend(words(&[10]));
   data.extend(words(parts.as_flattened()));

   // The SHA-1 at the start is for tools, and Android does not read it.
   let mut rest = vec![0; 20];
   rest.extend(words(&[DATA + len(&data), STRINGS, 0x1234_5678]));
   // Nothing linked, then how many there are of each part and where.
   rest.extend(words(&[0, 0, map, 5, STRINGS, 4, TYPES, 1, PROTOTYPE]));
   rest.extend(words(&[0, 0, 1, METHOD, 1, DEFINITION, len(&data), DATA]));
   rest.extend(words(&names));
   rest.extend(words(&[0, 1, 2, 3]));
   // `()V`, then `run` of the first class with it, then that class.
   rest.extend(words(&[3, 3, 0]));
   rest.extend(words(&[0, 4]));
   rest.extend(words(&[0, PUBLIC_FINAL, 1, DATA, NONE, 0, members, 0]));
   rest.extend(data);

   let mut out = b"dex\n035\0".to_vec();
   out.extend(words(&[adler32(&rest)]));
   out.extend(rest);
   out
}

fn words(words: &[u32]) -> Vec<u8> {
   words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

fn len(bytes: &[u8]) -> u32 {
   u32::try_from(bytes.len()).unwrap_or(u32::MAX)
}

fn adler32(bytes: &[u8]) -> u32 {
   let (low, high) = bytes.iter().fold((1, 0), |(low, high), byte| {
      let low = (low + u32::from(*byte)) % 65521;
      (low, (high + low) % 65521)
   });
   high << 16 | low
}

#[cfg(test)]
mod tests {
   use super::*;

   #[test]
   fn the_class_points_at_its_own_parts() {
      let dex = dex();
      let word =
         |at: usize| u32::from_le_bytes([dex[at], dex[at + 1], dex[at + 2], dex[at + 3]]) as usize;
      assert_eq!(word(0x20), dex.len());
      assert_eq!(word(0x68) + word(0x6C), dex.len());
      let string = |index: usize| {
         let at = word(word(0x3C) + 4 * index);
         let len = usize::from(dex[at]);
         assert_eq!(dex[at + 1 + len], 0);
         str::from_utf8(&dex[at + 1..=at + len]).unwrap().to_owned()
      };
      let class = word(0x64);
      let named = |index: usize| string(word(word(0x44) + 4 * index));
      assert_eq!(named(word(class)), "Lapp/sunbird/Task;");
      assert_eq!(named(word(class + 8)), "Ljava/lang/Object;");
      let interfaces = word(class + 12);
      assert_eq!(word(interfaces), 1);
      assert_eq!(named(word(interfaces + 4)), "Ljava/lang/Runnable;");
      assert_eq!(string(word(word(0x5C) + 4)), "run");
      let map = word(0x34);
      assert_eq!(map + 4 + 12 * word(map), dex.len());
   }
}
