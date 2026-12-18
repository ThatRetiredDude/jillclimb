let A = (async () => {}).constructor;
let G = (async function*() {}).constructor;
let t = Function.bind(null);
let calls = 0;
Object.defineProperty(t, "prototype", {
  get() {
    if (this !== t) throw 1;
    calls++;
    return G().length;
  },
});
let rejected = false;
try {
  Reflect.construct(A, ["await", ""], t);
} catch (e) {
  rejected = e instanceof SyntaxError && calls === 0;
}
let a = Reflect.construct(A, [], t);
let g = Reflect.construct(G, [], t);
rejected && calls === 2 && Object.getPrototypeOf(a) === A.prototype
  && Object.getPrototypeOf(g) === G.prototype;
