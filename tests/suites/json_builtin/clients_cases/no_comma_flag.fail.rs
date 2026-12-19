//@ check-fail
//@ diagnostic-span: 5..23
use jillclimb_json_output::Part;
pub fn edit(part: &mut Part) {
    part.comma = true;
    //~^ ERROR E0609
}
