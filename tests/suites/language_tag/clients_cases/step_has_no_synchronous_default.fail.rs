//@ check-fail
//@ diagnostic-span: 1..21
use jillclimb_language_tag::Work;
pub struct Fuel;
impl Work for Fuel {
//~^ ERROR E0046
    type Error = ();
    fn tick(&mut self) -> Result<(), ()> { Ok(()) }
}
