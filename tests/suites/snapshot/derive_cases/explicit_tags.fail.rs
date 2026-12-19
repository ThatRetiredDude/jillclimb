//@ check-fail
//@ diagnostic-span: 1..98
#[derive(jillclimb_snapshot_derive::Snapshot)] pub enum Mode { #[snapshot(tag = 7)] Read, Write }
//~^ ERROR each variant needs an explicit #[snapshot(tag = N)]
