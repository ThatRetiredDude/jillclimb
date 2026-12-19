//@ check-fail
//@ diagnostic-span: 17..43
use jillclimb_extension::HostFrame;
fn reply(frame: HostFrame<'_>) -> HostFrame<'_> {
    HostFrame { args: frame.args.values(), ..frame }
    //~^ ERROR E0308
}
