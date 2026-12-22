//! Check for accidental floating-point operations on raw bits.

#[cfg(target_arch = "x86_64")]
use std::arch::asm;

#[cfg(target_arch = "x86_64")]
const INVALID: u32 = 1;
#[cfg(target_arch = "x86_64")]
const DENORMAL: u32 = 1 << 1;
#[cfg(target_arch = "x86_64")]
const DENORMALS_ARE_ZERO: u32 = 1 << 6;

#[cfg(target_arch = "x86_64")]
struct Saved(u32);

#[cfg(target_arch = "x86_64")]
impl Saved {
    fn clear() -> Self {
        let saved = Self(read());
        assert_eq!(saved.0 & DENORMALS_ARE_ZERO, 0);
        saved.restore_masked(INVALID | DENORMAL);
        saved
    }

    fn check(self) {
        let flags = read() & (INVALID | DENORMAL);
        drop(self);
        assert_eq!(flags, 0, "unexpected floating-point exception");
    }

    fn restore_masked(&self, clear: u32) {
        let word = self.0 & !clear;
        // SAFETY: the live word was read on this thread. Only status
        // bits are cleared, leaving control and reserved bits unchanged.
        unsafe { asm!("ldmxcsr [{0}]", in(reg) &raw const word, options(nostack)) };
    }
}

#[cfg(target_arch = "x86_64")]
impl Drop for Saved {
    fn drop(&mut self) {
        self.restore_masked(0);
    }
}

/// Run the ordinary value assertions on all targets. On x86-64 also check
/// the sticky flags for signaling NaNs and denormal operands.
pub fn assert_status_preserved<T>(operation: impl FnOnce() -> T) -> T {
    #[cfg(target_arch = "x86_64")]
    let saved = Saved::clear();
    let result = operation();
    #[cfg(target_arch = "x86_64")]
    saved.check();
    result
}

#[cfg(target_arch = "x86_64")]
fn read() -> u32 {
    let mut word = 0_u32;
    // SAFETY: stmxcsr writes exactly one live, aligned u32.
    unsafe { asm!("stmxcsr [{0}]", in(reg) &raw mut word, options(nostack)) };
    word
}
