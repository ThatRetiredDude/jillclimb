//@ check-fail
//@ diagnostic-span: 9..58
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        buffer.truncate(0); grant.fill(1..2, 0).unwrap();
        //~^ ERROR E0499
    }
}
