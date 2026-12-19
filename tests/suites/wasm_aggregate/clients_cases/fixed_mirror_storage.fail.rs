//@ check-fail
//@ diagnostic-span: 22..41
use willclimb::Mirror;
pub fn transfer<B: AsRef<[u8]> + AsMut<[u8]>>(bytes: &mut [u8], _other: &mut B) {
    let mut mirror = Mirror::new(_other);
    //~^ ERROR E0308
    mirror.write().fill(0);
    let _ = mirror.read();
}
