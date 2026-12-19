//@ check-fail
//@ diagnostic-span: 5..15
use willclimb::Mirror;
pub fn transfer<B: AsRef<[u8]> + AsMut<[u8]>>(bytes: &mut [u8], _other: &mut B) {
    let mut mirror = Mirror::new(bytes);
    bytes.fill(0);
    //~^ ERROR E0499
    let _ = mirror.read();
}
