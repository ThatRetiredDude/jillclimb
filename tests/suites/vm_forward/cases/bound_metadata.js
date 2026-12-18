let order = 0;
function f(x) {
  return x;
}
const before = Reflect.getPrototypeOf(f);
Reflect.defineProperty(f, "length", {
  get() {
    order = 1;
    Reflect.setPrototypeOf(f, null);
    return 3.8;
  },
});
Reflect.defineProperty(f, "name", {
  get() {
    order = order * 10 + 2;
    return "\uD800";
  },
});
const g = f.bind(null, 5);
if (Reflect.getPrototypeOf(g) !== before || Reflect.getPrototypeOf(f) !== null)
  throw 1;
if (g.length !== 2 || g.name !== "bound \uD800") throw 2;
order * 10 + g();
