//@ check-pass
use jillclimb_json_output::{Gap, Options, Replacer};
pub fn options(id: jillclimb_value::ObjectId) -> Option<Options> {
    Options::new(0, Replacer::Function(id), Gap::default())
}
