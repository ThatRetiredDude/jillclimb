function C() {}
let o = new C();
o.empty = undefined;
o.large = 42n;
o.proxy = new Proxy(o, {
  get() {
    throw 1;
  },
});
Object.defineProperty(o, "effect", {
  get() {
    throw 2;
  },
});
o;
