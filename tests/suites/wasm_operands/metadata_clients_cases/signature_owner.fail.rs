//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_extension_operands::Signature;
use willclimb::module::Metadata;
pub fn select<'a>(a: &Metadata<'a>, b: &Metadata<'a>) {
    let mut sig = Signature::imported(a, 0).unwrap();
    let _ = &sig;
    sig.types = b.view().types;
    //~^ ERROR E0616
    let _ = sig;
}
