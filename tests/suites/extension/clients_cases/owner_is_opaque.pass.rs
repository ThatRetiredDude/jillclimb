//@ check-pass
use jillclimb_extension::ExtensionOwner;
fn compare(mut owner: ExtensionOwner, other: ExtensionOwner) {
    let _ = owner == other;
}
