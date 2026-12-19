//@ check-fail
//@ diagnostic-span: 9..60
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        let written = grant.writer(1..2).unwrap()(0).unwrap();
        assert!(written.valid()); assert!(written.valid());
        //~^ ERROR E0382
    }
}
