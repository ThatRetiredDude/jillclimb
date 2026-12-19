//@ check-fail
//@ diagnostic-span: 5..65
use jillclimb_policy::{Fault, Reservation};
pub fn replace<T>(guard: Reservation<'_>, dst: &mut T, next: T, old: usize)
    -> Result<(), Fault<()>> {
    guard.replace_storage(dst, next, old)?; guard.keep(); Ok(())
    //~^ ERROR E0382
}
