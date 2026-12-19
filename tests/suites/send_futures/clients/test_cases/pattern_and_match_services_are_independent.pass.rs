//@ check-pass
use jillclimb::{MatchHost, PatternHost};
fn movable(_: impl Future + Send) {}
fn pattern<H: PatternHost>(host: &H) { movable(host.regexp_pattern(1)) }
fn frames<H: MatchHost>(host: &H) { movable(host.regexp_match(1)) }
