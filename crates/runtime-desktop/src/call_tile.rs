//! Black behind the people in a call, for the `black-call-tiles` tweak.
//! Discord's pick of a tile's background goes through a shim that answers
//! black while the tweak is held, and otherwise jumps to it with every
//! register as Discord passed it.

use std::sync::atomic::{
   AtomicBool,
   AtomicUsize,
   Ordering,
};

use phoenix_hook::image::Image;
use phoenix_sigs::locate::call_tile;

static BLACK: AtomicBool = AtomicBool::new(false);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

pub fn install(image: &Image<'static>, ix: &crate::located::LazyIndex<'_>) {
   match crate::located::get("call_tile::background", || call_tile::background(ix)) {
      Ok(pick) => {
         // SAFETY: runs before Discord's threads. The shim keeps the ABI, and
         // the function owns nothing it is given that would be left behind.
         let original = unsafe {
            crate::hook::<usize>(
               image,
               pick,
               shim as *const () as usize,
               "call tile background",
            )
         };
         if let Some(original) = original {
            ORIGINAL.store(original, Ordering::Release);
         }
      },
      Err(err) => log::warn!("call tiles: {err}, they keep Discord's colours"),
   }
}

pub fn ready() -> bool {
   ORIGINAL.load(Ordering::Acquire) != 0
}

pub fn blacken(on: bool) {
   if BLACK.swap(on, Ordering::AcqRel) != on {
      crate::accessories::invalidate_discord_windows();
   }
}

// One colour: tag 0, then hue, saturation and lightness 0 with alpha 1. The
// return slot comes back in `rax`, as from the function itself.
#[cfg(target_arch = "x86_64")]
macro_rules! shim {
   ($slot:literal) => {
      #[unsafe(naked)]
      extern "C" fn shim() {
         core::arch::naked_asm!(
            "cmp byte ptr [rip + {black}], 0",
            "je 2f",
            concat!("mov rax, ", $slot),
            "mov dword ptr [rax], 0",
            "mov qword ptr [rax + 4], 0",
            "mov dword ptr [rax + 12], 0",
            "mov dword ptr [rax + 16], 0x3f800000",
            "ret",
            "2:",
            "jmp qword ptr [rip + {original}]",
            black = sym BLACK,
            original = sym ORIGINAL,
         );
      }
   };
}
#[cfg(all(target_arch = "x86_64", windows))]
shim!("rcx");
#[cfg(all(target_arch = "x86_64", not(windows)))]
shim!("rdi");

// ELF and COFF spell the page and low-12 relocations differently from Mach-O.
#[cfg(target_arch = "aarch64")]
macro_rules! shim {
   ($black:literal, $black_low:literal, $original:literal, $original_low:literal) => {
      #[unsafe(naked)]
      extern "C" fn shim() {
         core::arch::naked_asm!(
            concat!("adrp x16, ", $black),
            concat!("ldrb w16, [x16, ", $black_low, "]"),
            "cbz w16, 2f",
            "str wzr, [x8]",
            "stur xzr, [x8, #4]",
            "str wzr, [x8, #12]",
            "mov w16, #0x3f800000",
            "str w16, [x8, #16]",
            "ret",
            "2:",
            concat!("adrp x16, ", $original),
            concat!("ldr x16, [x16, ", $original_low, "]"),
            "br x16",
            black = sym BLACK,
            original = sym ORIGINAL,
         );
      }
   };
}
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
shim!(
   "{black}@PAGE",
   "{black}@PAGEOFF",
   "{original}@PAGE",
   "{original}@PAGEOFF"
);
#[cfg(all(target_arch = "aarch64", not(target_os = "macos")))]
shim!("{black}", ":lo12:{black}", "{original}", ":lo12:{original}");
