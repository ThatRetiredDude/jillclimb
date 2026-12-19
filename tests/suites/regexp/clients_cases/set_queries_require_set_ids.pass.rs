//@ check-pass
use jillclimb_regexp::{Pattern, SetId};
pub fn strings(p: Pattern<'_>, set: SetId) -> bool {
    p.may_contain_strings(set)
}
