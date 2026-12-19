//@ check-fail
//@ diagnostic-span: 5..17
use willclimb::Buffer;
pub fn last<B: Buffer<u8>>(buffer: &mut B) -> Option<u8> {
    buffer.pop()
    //~^ ERROR E0599
}
