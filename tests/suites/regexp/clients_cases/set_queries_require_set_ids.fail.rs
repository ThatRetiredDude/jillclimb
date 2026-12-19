//@ check-fail
//@ diagnostic-span: 7..36
use jillclimb_regexp::{Pattern, SetId};
pub fn strings(p: Pattern<'_>, set: SetId) -> bool {
    p.may_contain_strings(p.root())
    //~^ ERROR E0308
}
