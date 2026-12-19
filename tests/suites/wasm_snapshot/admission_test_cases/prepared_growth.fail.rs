//@ check-fail
//@ diagnostic-span: 21..73
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        let write = buffer.grow_vacant(2).unwrap().unwrap().writer(1..2).unwrap();
        //~^ ERROR E0599
        write(0).unwrap();
    }
}
