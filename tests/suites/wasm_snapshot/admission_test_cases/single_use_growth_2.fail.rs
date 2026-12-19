//@ check-fail
//@ diagnostic-span: 9..30
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        let _ = grant.writer;
        //~^ ERROR E0616
    }
}
