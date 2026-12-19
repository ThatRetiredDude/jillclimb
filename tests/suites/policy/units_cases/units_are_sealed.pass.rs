//@ check-pass
use jillclimb_policy::Resource;
pub trait Local { fn resource(self) -> Resource; }
#[derive(Clone, Copy)]
pub struct Fuel;
impl Local for Fuel { fn resource(self) -> Resource { Resource::Fuel } }
