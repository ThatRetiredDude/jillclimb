//@ check-pass
use willclimb::Buffer;
pub fn extend<B: Buffer<u8>>(buffer: &mut B) {
    if let Some(Ok(grant)) = willclimb::VacantSuffix::request(buffer, 2) {
        grant.fill(1..2, 0).unwrap();
    }
}
