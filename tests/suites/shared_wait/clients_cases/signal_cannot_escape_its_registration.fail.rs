//@ check-fail
//@ diagnostic-span: 5..26
use jillclimb::WaitSignal;
pub fn static_signal(flag: WaitSignal<'static>) -> bool { flag.notified() }
pub fn observe(signal: WaitSignal<'_>) -> bool {
    static_signal(signal)
    //~^ ERROR E0521
}
