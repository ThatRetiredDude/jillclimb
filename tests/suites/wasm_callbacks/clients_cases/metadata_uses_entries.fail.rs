//@ check-fail
//@ diagnostic-span: 15..34
use willclimb::{CallEntry, FuncAddr, Host, SignatureAddr, SignatureEntry, Store, TypeEntry, TypeOwner};
pub fn read<H: Host>(s: &Store<'_, H>, f: CallEntry, raw: FuncAddr) {
    let _ = s.function_index(raw);
    //~^ ERROR E0308
    let sig = SignatureEntry::Func(f);
    let _ = s.signature(sig);
    let _ = s.owner(TypeEntry::Signature(sig));
}
