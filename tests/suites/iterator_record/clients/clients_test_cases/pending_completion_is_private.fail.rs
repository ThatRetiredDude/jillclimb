//@ check-fail
//@ diagnostic-span: 13..33
pub fn visit(mut close: jillclimb_iterator_record::Closing) {
    let _ = &mut close.original;
    //~^ ERROR E0616
}
