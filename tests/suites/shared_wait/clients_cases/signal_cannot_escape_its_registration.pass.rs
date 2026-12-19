//@ check-pass
use jillclimb::WaitSignal;
pub fn static_signal(flag: WaitSignal<'static>) -> bool { flag.notified() }
pub fn observe(signal: WaitSignal<'_>) -> bool {
    signal.notified()
}
