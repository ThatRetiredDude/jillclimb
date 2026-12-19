//@ check-pass
use jillclimb_language_tag::Work;
pub struct Fuel;
impl Work for Fuel { async fn step(&mut self) -> Result<(), ()> { Ok(()) }
    type Error = ();
    fn tick(&mut self) -> Result<(), ()> { Ok(()) }
}
