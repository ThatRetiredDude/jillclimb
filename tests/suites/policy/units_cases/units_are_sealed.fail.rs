//@ check-fail
//@ diagnostic-span: 1..43
use jillclimb_policy::Resource;
pub trait Local { fn resource(self) -> Resource; }
#[derive(Clone, Copy)]
pub struct Fuel;
impl jillclimb_policy::live::Unit for Fuel { fn resource(self) -> Resource { Resource::Fuel } }
//~^ ERROR E0277
