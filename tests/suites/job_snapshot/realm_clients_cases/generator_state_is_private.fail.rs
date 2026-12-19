//@ check-fail
//@ diagnostic-span: 5..25
use jillclimb_heap::{HeapHost, GeneratorEdit, AsyncGenerator};
pub fn replace<H:HeapHost>(edit:GeneratorEdit<'_,H>,other:AsyncGenerator) {
    *edit.state = other;
    //~^ ERROR E0616
    let _ = edit.rest();
}
