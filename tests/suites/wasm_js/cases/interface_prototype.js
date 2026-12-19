const W = WebAssembly, bytes = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
const tag = new W.Tag({ parameters: [] });
function target() {}
const cases = [
  [W.Module, [bytes]],
  [W.Instance, [new W.Module(bytes)]],
  [W.Tag, [{ parameters: [] }]],
  [W.Memory, [{ initial: 0 }]],
  [W.Table, [{ element: "externref", initial: 0 }]],
  [W.Global, [{ value: "i32" }]],
  [W.Exception, [tag, []]],
];
cases.every(([ctor, args]) => {
  target.prototype = 123;
  const a = Reflect.construct(ctor, args, target);
  const b = Reflect.construct(ctor, args, target.bind(null));
  const proxy = new Proxy(ctor.bind(null), {});
  const wrapped = new proxy(...args);
  target.prototype = Object.prototype;
  const c = Reflect.construct(ctor, args, target);
  class Derived extends ctor {}
  const d = new Derived(...args);
  target.prototype = legacy; // typeof reports "undefined" for this host object.
  const e = Reflect.construct(ctor, args, target);
  return Object.getPrototypeOf(e) === legacy
    && Object.getPrototypeOf(ctor) === Function.prototype
    && d instanceof Derived && d instanceof ctor
    && Object.getPrototypeOf(a) === ctor.prototype
    && Object.getPrototypeOf(b) === ctor.prototype
    && Object.getPrototypeOf(wrapped) === ctor.prototype
    && Object.getPrototypeOf(c) === Object.prototype
    && Object.getPrototypeOf(ctor.prototype) === Object.prototype;
});
