//@ check-fail
//@ diagnostic-span: 9..54
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        let written = grant.writer(1..2).unwrap()(0).unwrap();
        buffer.truncate(0); assert!(written.valid());
        //~^ ERROR E0499
    }
}
