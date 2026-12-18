let n = 64;
const target = new Proxy(function() {}, {
  get(t, k, r) {
    if (r !== target || k !== "prototype") throw 1;
    const i = n--;
    if (i === 0) return null;
    return Reflect.construct(Array, [i, -i], target);
  },
});
Reflect.get = undefined;
let a = Reflect.construct(Array, [4], target),
  ok = n === -1 && a.length === 4 && !Object.hasOwn(a, 0);
for (let i = 64; i > 0; i--) {
  a = Object.getPrototypeOf(a);
  ok = ok && a[0] === i && a[1] === -i;
}
ok && Object.getPrototypeOf(a) === Array.prototype;
