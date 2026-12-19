//@ check-pass
use willclimb::Buffer;
pub fn last<B: Buffer<u8>>(buffer: &mut B) -> Option<u8> {
    buffer.as_ref().last().copied()
}
