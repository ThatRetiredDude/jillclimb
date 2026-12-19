//@ check-fail
//@ diagnostic-span: 50..69
use jillclimb::{NodeHost, ParseFrameHost};
fn movable(_: impl Future + Send) {}
fn nodes<H: NodeHost>(host: &H) { movable(host.parse_nodes(1)) }
fn frames<H: ParseFrameHost>(host: &H) { movable(host.parse_nodes(1)) }
//~^ ERROR E0599
