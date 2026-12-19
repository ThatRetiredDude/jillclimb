//@ check-pass
use jillclimb_regexp::{Tick, Work};
struct Worker;
impl Tick for Worker {
    type Error = ();
    fn tick(&mut self) -> Result<(), ()> { Ok(()) }
}
impl Work for Worker { async fn step(&mut self) -> Result<(), ()> { self.tick() } }
