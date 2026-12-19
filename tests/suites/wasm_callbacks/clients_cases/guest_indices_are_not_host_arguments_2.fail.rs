//@ check-fail
//@ diagnostic-span: 22..87
use willclimb::{CallEntry, Host, HostValue, Store, Value};
pub fn send<H: Host>(s: &mut Store<'_, H>, f: CallEntry, v: HostValue, raw: Value) {
    drop(s.invoke(f, &[Value::Ref(willclimb::Reference::Func(willclimb::FuncAddr(0)))]));
    //~^ ERROR E0308
}
