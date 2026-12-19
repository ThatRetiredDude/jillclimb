//@ check-fail
//@ diagnostic-span: 9..47
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        let write = grant.writer(1..2).unwrap();
        buffer.truncate(0); write(0).unwrap();
        //~^ ERROR E0499
    }
}
