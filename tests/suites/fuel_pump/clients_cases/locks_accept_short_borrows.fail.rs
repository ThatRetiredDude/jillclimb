//@ check-fail
//@ diagnostic-span: 9..62
use std::sync::Mutex;
pub struct Lock;
impl willclimb::FuelLock for Lock {
    type Slot<S: Send> = Mutex<S>;
    fn occupied<S: Send>(state: S) -> Mutex<S> {
        let _: &dyn std::any::Any = &state; Mutex::new(state)
        //~^ ERROR E0310
    }
    fn with<S: Send, T>(slot: &Mutex<S>, edit: impl FnOnce(&mut S) -> T) -> T {
        edit(&mut slot.lock().unwrap())
    }
}
