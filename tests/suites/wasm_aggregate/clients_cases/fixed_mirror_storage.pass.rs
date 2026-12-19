//@ check-pass
use willclimb::Mirror;
pub fn transfer<B: AsRef<[u8]> + AsMut<[u8]>>(bytes: &mut [u8], _other: &mut B) {
    let mut mirror = Mirror::new(bytes);
    mirror.write().fill(0);
    let _ = mirror.read();
}
