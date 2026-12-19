//@ check-fail
//@ diagnostic-span: 5..62
use jillclimb_extension::Target;
pub fn enter(id: jillclimb_value::ObjectId) -> Target {
    Target::Initialize(jillclimb_extension::InstallEntry(id))
    //~^ ERROR E0603
}
