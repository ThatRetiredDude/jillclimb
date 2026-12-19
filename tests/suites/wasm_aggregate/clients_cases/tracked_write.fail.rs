//@ check-fail
//@ diagnostic-span: 24..44
use willclimb_memory::Writes;

pub fn store(mut memory: Writes<'_, u8>) {
    if let Some(dst) = memory.slice.get_mut(0..1) {
    //~^ ERROR E0616
        dst.fill(1);
    }
}
