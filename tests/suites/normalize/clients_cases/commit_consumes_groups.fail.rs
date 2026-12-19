//@ check-fail
//@ diagnostic-span: 13..29
pub fn scatter(mut out: jillclimb_utf16::PointWriter<'_, '_>) {
    let groups = out.groups::<2>();
    let _ = groups.commit();
    let _ = groups.commit();
    //~^ ERROR E0382
}
