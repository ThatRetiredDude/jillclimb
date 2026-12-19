//@ check-fail
//@ diagnostic-span: 5..27
use jillclimb_extension::Target;
pub fn enter(id: jillclimb_value::ObjectId) -> Target {
    Target::Initialize(id)
    //~^ ERROR E0308
}
