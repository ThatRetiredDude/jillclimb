//@ check-fail
//@ diagnostic-span: 5..30
use jillclimb_iterator_argument::Rejection;
use jillclimb_value::Value;
pub fn reason(_value: Value) -> Rejection {
    Rejection::Object(_value)
    //~^ ERROR E0618
}
