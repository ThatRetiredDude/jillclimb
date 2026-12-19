//@ check-fail
//@ diagnostic-span: 9..68
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        grant.fill(1..2, 0).unwrap(); grant.fill(1..2, 0).unwrap();
        //~^ ERROR E0382
    }
}
