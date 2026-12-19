//@ check-fail
//@ diagnostic-span: 9..19
use jillclimb_buffers::AtomicDestination;
pub fn publish(destination: AtomicDestination<'_>) {
    if let AtomicDestination::Local(lane) = destination {
        lane.bytes.fill(0);
        //~^ ERROR E0616
    }
}
