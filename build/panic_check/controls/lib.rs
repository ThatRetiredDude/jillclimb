//! Link each control separately so an unrelated panic cannot mask a broken check.
#![no_std]
#![forbid(unsafe_code)]

use core::future::{Future, poll_fn};
use core::pin::{Pin, pin};
use core::task::Poll;

type Request = fn() -> Poll<u32>;
type Run = fn(Pin<&mut dyn Future<Output = u32>>);

/// A checked lookup must link even without the async exception.
#[inline(never)]
pub fn clean(values: &[u32], index: usize) -> Option<u32> {
    values.get(index).copied()
}

/// The executor may poll again after completion or an unwind.
#[inline(never)]
pub fn async_clean(request: Request, run: Run) {
    run(pin!(wait(request)));
}

/// Exempting repoll guards must leave ordinary panics in the same future visible.
#[inline(never)]
pub fn async_bad(request: Request, run: Run) {
    run(pin!(wait_and_check(request)));
}

/// # Panics
/// An out-of-bounds index must retain the bounds check.
#[inline(never)]
pub fn bounds(values: &[u32], index: usize) -> u32 {
    values[index]
}

/// # Panics
/// Adding to `u32::MAX` must still panic under optimization.
#[inline(never)]
pub fn overflow(value: u32) -> u32 {
    value + 1
}

/// # Panics
/// A length mismatch must lead to a panic inside `core`.
#[inline(never)]
pub fn through_core(dst: &mut [u8], src: &[u8]) {
    dst.copy_from_slice(src);
}

/// # Panics
/// A user panic with the same message as a repoll guard must still fail the link.
#[inline(never)]
pub fn explicit() -> ! {
    panic!("`async fn` resumed after completion")
}

async fn wait(request: Request) -> u32 {
    poll_fn(|_| request()).await
}

async fn wait_and_check(request: Request) -> u32 {
    let value = poll_fn(|_| request()).await;
    assert!(value > 0);
    value
}
