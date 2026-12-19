//@ check-fail
//@ diagnostic-span: 15..50
use willclimb::{CallEntry, FuncAddr, Host, SignatureAddr, SignatureEntry, Store, TypeEntry, TypeOwner};
pub fn read<H: Host>(s: &Store<'_, H>, f: CallEntry, raw: FuncAddr) {
    let _ = s.function_index(f);
    let sig = SignatureEntry::Func(f);
    let _ = s.signature(SignatureAddr::Func(raw));
    //~^ ERROR E0308
    let _ = s.owner(TypeEntry::Signature(sig));
}
