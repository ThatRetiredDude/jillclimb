//@ check-pass
use jillclimb_buffers::AtomicDestination;
pub fn publish(destination: AtomicDestination<'_>) {
    if let AtomicDestination::Local(lane) = destination {
        lane.into_mut().fill(0);
    }
}
