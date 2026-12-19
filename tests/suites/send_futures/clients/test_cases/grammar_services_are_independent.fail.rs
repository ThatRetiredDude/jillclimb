//@ check-fail
//@ diagnostic-span: 43..63
use jillclimb::{NodeHost, ParseFrameHost};
fn movable(_: impl Future + Send) {}
fn nodes<H: NodeHost>(host: &H) { movable(host.parse_frames(1)) }
//~^ ERROR E0599
fn frames<H: ParseFrameHost>(host: &H) { movable(host.parse_frames(1)) }
