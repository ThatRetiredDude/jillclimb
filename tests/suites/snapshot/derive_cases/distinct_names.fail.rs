//@ check-fail
//@ diagnostic-span: 1..118
#[derive(jillclimb_snapshot_derive::Snapshot)] pub struct Span { start: u32, #[snapshot(rename = "start")] end: u32 }
//~^ ERROR duplicate snapshot name
