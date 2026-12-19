//@ check-fail
//@ diagnostic-span: 1..24
use jillclimb_regexp::{Tick, Work};
struct Worker;
impl Tick for Worker {
    type Error = ();
    fn tick(&mut self) -> Result<(), ()> { Ok(()) }
}
impl Work for Worker {}
//~^ ERROR E0046
