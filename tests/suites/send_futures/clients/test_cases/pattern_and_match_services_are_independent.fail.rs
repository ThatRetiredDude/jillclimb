//@ check-fail
//@ diagnostic-span: 48..68
use jillclimb::{MatchHost, PatternHost};
fn movable(_: impl Future + Send) {}
fn pattern<H: PatternHost>(host: &H) { movable(host.regexp_match(1)) }
//~^ ERROR E0599
fn frames<H: MatchHost>(host: &H) { movable(host.regexp_match(1)) }
