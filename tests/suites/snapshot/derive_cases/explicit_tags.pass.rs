//@ check-pass
#[derive(jillclimb_snapshot_derive::Snapshot)] pub enum Mode { #[snapshot(tag = 7)] Read, #[snapshot(tag = 2)] Write }
