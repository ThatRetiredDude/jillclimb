//@ check-fail
//@ diagnostic-span: 17..39
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        let written = grant.writer(1..2).unwrap()(0).unwrap();
        assert!(written.valid(&[0; 2]));
        //~^ ERROR E0061
    }
}
