let o = {}, s = Symbol(), registered = Symbol.for("weak");
let w = new WeakRef(o), r = new FinalizationRegistry(() => {});
function invalid(f) {
  try {
    f();
    return false;
  } catch (e) {
    return e.name === "TypeError";
  }
}
w.deref() === o && new WeakRef(s).deref() === s
  && new WeakRef(Symbol.iterator).deref() === Symbol.iterator
  && WeakRef.prototype[Symbol.toStringTag] === "WeakRef"
  && FinalizationRegistry.prototype[Symbol.toStringTag]
    === "FinalizationRegistry"
  && WeakRef.length === 1 && FinalizationRegistry.length === 1
  && w.deref.length === 0 && r.register.length === 2
  && r.unregister.length === 1
  && invalid(() => WeakRef(o)) && invalid(() => new WeakRef(null))
  && invalid(() => new WeakRef(registered)) && invalid(() => w.deref.call(r))
  && invalid(() => FinalizationRegistry(() => {}))
  && invalid(() => new FinalizationRegistry(o))
  && invalid(() => r.register.call(w, o))
  && invalid(() => r.unregister.call(w, s))
  && invalid(() => r.register.call(null, o))
  && invalid(() => r.unregister.call(s, s))
  && invalid(() => r.register(o, o)) && invalid(() => r.register(s, s))
  && invalid(() => r.register(registered, 5))
  && invalid(() => r.register(o, 5, null))
  && invalid(() => r.register(o, 5, registered))
  && invalid(() => r.unregister(registered))
  && invalid(() => r.unregister()) && !r.unregister(o);
