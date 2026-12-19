//@ check-fail
//@ diagnostic-span: 5..22
use jillclimb_extension::ExtensionOwner;
fn compare(mut owner: ExtensionOwner, other: ExtensionOwner) {
    owner.serial = 0;
    //~^ ERROR E0616
}
