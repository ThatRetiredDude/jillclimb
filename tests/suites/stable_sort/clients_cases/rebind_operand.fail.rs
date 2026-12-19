//@ check-fail
//@ diagnostic-span: 5..45
use jillclimb_stable_sort::Resume;
use jillclimb_value::Value;
pub fn operand(resume: &mut Resume, other: Value) -> Value {
    resume.pair[0] = other; resume.pair()[0]
    //~^ ERROR E0616
}
