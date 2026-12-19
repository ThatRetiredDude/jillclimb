//@ check-fail
//@ diagnostic-span: 26..52
pub fn class(point: jillclimb_utf16::CodePoint) -> u8 {
    jillclimb_normalize::combining_class(0x11_0000)
    //~^ ERROR E0308
}
