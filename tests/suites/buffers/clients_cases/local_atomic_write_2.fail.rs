//@ check-fail
//@ diagnostic-span: 9..41
use jillclimb_buffers::AtomicDestination;
pub fn publish(destination: AtomicDestination<'_>) {
    if let AtomicDestination::Local(lane) = destination {
        lane.into_mut(); lane.into_mut().fill(0);
        //~^ ERROR E0382
    }
}
