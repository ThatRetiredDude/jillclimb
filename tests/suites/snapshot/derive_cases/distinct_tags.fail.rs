//@ check-fail
//@ diagnostic-span: 1..119
#[derive(jillclimb_snapshot_derive::Snapshot)] pub enum Mode { #[snapshot(tag = 7)] Read, #[snapshot(tag = 7)] Write }
//~^ ERROR duplicate snapshot tag
