//! Calls to COM objects through their raw vtables.

/// A COM object, which starts with its vtable.
pub type Com = *mut *const usize;

#[repr(C)]
#[derive(PartialEq, Eq)]
pub struct Guid(pub u32, pub u16, pub u16, pub [u8; 8]);

/// Method `index` of `this`'s vtable, as `F`.
///
/// # Safety
///
/// `this` is a live COM object whose method at `index` has the signature
/// `F`.
pub unsafe fn method<F: Copy>(this: Com, index: usize) -> F {
   // SAFETY: forwarded from the caller; a vtable slot is a function pointer.
   unsafe { std::mem::transmute_copy(&*(*this).add(index)) }
}

/// # Safety
///
/// `this` is a live COM object the caller owns a reference to.
pub unsafe fn release(this: Com) {
   // SAFETY: `IUnknown::Release` is slot 2 of every COM vtable.
   unsafe { method::<unsafe extern "system" fn(Com) -> u32>(this, 2)(this) };
}

/// The `*out` a successful `call` wrote.
pub fn out(what: &str, call: impl FnOnce(*mut Com) -> i32) -> Result<Com, String> {
   let mut object = std::ptr::null_mut();
   let hr = call(&raw mut object);
   if hr < 0 || object.is_null() {
      return Err(format!("{what} failed: {hr:#x}"));
   }
   Ok(object)
}
