//@ check-pass
use jillclimb_extension::Target;
pub fn enter(id: jillclimb_value::ObjectId) -> Target {
    Target::Start(id)
}
