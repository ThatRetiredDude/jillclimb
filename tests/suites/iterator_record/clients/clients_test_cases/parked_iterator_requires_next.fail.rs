//@ check-fail
//@ diagnostic-span: 20..24
use jillclimb_array_from::Captured;
pub fn keep(record:Captured) -> Captured {
    Captured {next:None,..record}
    //~^ ERROR E0308
}
