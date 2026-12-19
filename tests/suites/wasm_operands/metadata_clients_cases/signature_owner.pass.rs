//@ check-pass
use jillclimb_extension_operands::Signature;
use willclimb::module::Metadata;
pub fn select<'a>(a: &Metadata<'a>, b: &Metadata<'a>) {
    let mut sig = Signature::imported(a, 0).unwrap();
    let _ = &sig;
    sig = Signature::imported(b, 0).unwrap();
    let _ = sig;
}
