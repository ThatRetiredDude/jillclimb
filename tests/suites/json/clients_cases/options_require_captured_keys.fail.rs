//@ check-fail
//@ diagnostic-span: 21..39
use jillclimb_json_output::{Gap, Options, Replacer};
pub fn options(id: jillclimb_value::ObjectId) -> Option<Options> {
    Options::new(0, Replacer::Keys(id), Gap::default())
    //~^ ERROR E0308
}
