//@ check-fail
//@ diagnostic-span: 5..35
use std::sync::Mutex;
pub struct Lock;
impl willclimb::FuelLock for Lock {
    type Slot<S: Send> = Mutex<S>;
    fn occupied<S: Send + 'static>(state: S) -> Mutex<S> {
    //~^ ERROR E0276
        Mutex::new(state)
    }
    fn with<S: Send, T>(slot: &Mutex<S>, edit: impl FnOnce(&mut S) -> T) -> T {
        edit(&mut slot.lock().unwrap())
    }
}
