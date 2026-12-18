class C {
  #slot;
  set(x) {
    this.#slot = x;
  }
  static read(obj) {
    return obj.#slot;
  }
  static has(obj) {
    return #slot in obj;
  }
}
const target = new C();
const pair = Proxy.revocable(target, {
  has() {
    throw 1;
  },
  get() {
    throw 2;
  },
});
target.set(pair.proxy);
