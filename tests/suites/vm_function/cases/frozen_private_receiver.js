class Base {
  constructor(o) {
    return o;
  }
}
class Derived extends Base {
  #value = 41;
  set #write(v) {
    this.#value = v;
  }
  static update(o) {
    if (!(#write in o)) return false;
    o.#write = o.#value + 1;
    return o.#value === 42;
  }
}
const o = Object.freeze({});
new Derived(o) === o && Derived.update(o) && Object.isFrozen(o);
