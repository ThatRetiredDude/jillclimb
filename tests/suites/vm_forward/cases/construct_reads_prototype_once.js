let order = 0;
function C(a, b) {
  if (new.target !== alternate || a !== first || b !== alternate) throw 1;
  order = order * 10 + 5;
}
const alternate = C.bind(null);
const first = {};
Reflect.defineProperty(alternate, "prototype", {
  configurable: true,
  get() {
    if (this !== alternate) throw 2;
    order = order * 10 + 4;
    Reflect.defineProperty(this, "prototype", { value: {} });
    return first;
  },
});
const args = {
  get length() {
    order = 1;
    return 2;
  },
  get 0() {
    order = order * 10 + 2;
    return first;
  },
  get 1() {
    order = order * 10 + 3;
    return alternate;
  },
};
const instance = Reflect.construct(C, args, alternate);
if (Reflect.getPrototypeOf(instance) !== first || alternate.prototype === first)
  throw 3;
order;
