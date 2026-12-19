//@ check-pass
use jillclimb::{NodeHost, ParseFrameHost};
fn movable(_: impl Future + Send) {}
fn nodes<H: NodeHost>(host: &H) { movable(host.parse_nodes(1)) }
fn frames<H: ParseFrameHost>(host: &H) { movable(host.parse_frames(1)) }
