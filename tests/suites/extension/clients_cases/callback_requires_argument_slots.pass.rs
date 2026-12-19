//@ check-pass
use jillclimb_extension::HostFrame;
fn reply(frame: HostFrame<'_>) -> HostFrame<'_> {
    HostFrame { args: frame.args, ..frame }
}
