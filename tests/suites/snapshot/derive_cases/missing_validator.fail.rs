//@ check-fail
//@ diagnostic-span: 1..110
#[derive(jillclimb_snapshot_derive::Snapshot)] #[snapshot(validate)] pub struct Span { start: u32, end: u32 }
//~^ ERROR E0277
