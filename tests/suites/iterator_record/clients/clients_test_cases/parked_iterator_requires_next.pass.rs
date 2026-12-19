//@ check-pass
use jillclimb_array_from::Captured;
pub fn keep(record:Captured) -> Captured {
    Captured {next:record.next,..record}
}
