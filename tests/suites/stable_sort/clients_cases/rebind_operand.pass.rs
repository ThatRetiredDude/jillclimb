//@ check-pass
use jillclimb_stable_sort::Resume;
use jillclimb_value::Value;
pub fn operand(resume: &mut Resume, other: Value) -> Value {
    resume.pair()[0]
}
