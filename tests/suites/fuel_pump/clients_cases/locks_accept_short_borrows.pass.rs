//@ check-pass
use std::sync::Mutex;
pub struct Lock;
impl willclimb::FuelLock for Lock {
    type Slot<S: Send> = Mutex<S>;
    fn occupied<S: Send>(state: S) -> Mutex<S> {
        Mutex::new(state)
    }
    fn with<S: Send, T>(slot: &Mutex<S>, edit: impl FnOnce(&mut S) -> T) -> T {
        edit(&mut slot.lock().unwrap())
    }
}
