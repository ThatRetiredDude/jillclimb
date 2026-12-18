let a = create(), b = create();
let C = a.eval(
  "(class extends null { constructor(x) { if (x === -1) return this; return x } })",
);
let wrapped = new Proxy(C.bind(null), {});
b.Parent = C;
let D = b.eval("(class extends Parent { constructor(x) { super(x) } })");
function raises(f, kind) {
  try {
    f();
  } catch (e) {
    return Object.getPrototypeOf(e) === kind.prototype;
  }
  return false;
}
let marker = {};
new C(marker) === marker && new D(marker) === marker;
