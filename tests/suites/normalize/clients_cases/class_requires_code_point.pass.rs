//@ check-pass
pub fn class(point: jillclimb_utf16::CodePoint) -> u8 {
    jillclimb_normalize::combining_class(point)
}
