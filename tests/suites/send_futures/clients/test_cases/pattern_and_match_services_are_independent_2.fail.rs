//@ check-fail
//@ diagnostic-span: 45..67
use jillclimb::{MatchHost, PatternHost};
fn movable(_: impl Future + Send) {}
fn pattern<H: PatternHost>(host: &H) { movable(host.regexp_pattern(1)) }
fn frames<H: MatchHost>(host: &H) { movable(host.regexp_pattern(1)) }
//~^ ERROR E0599
