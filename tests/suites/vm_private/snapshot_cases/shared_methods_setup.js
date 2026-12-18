class Base {
  get base() {
    return 2;
  }
  static get base() {
    return 5;
  }
}
let make = seed =>
  class extends Base {
    static #n = seed;
    static get #x() {
      return this.#n;
    }
    static set #x(v) {
      this.#n = v;
    }
    static #inc() {
      return super.base + ++this.#x;
    }
    static next() {
      return this.#inc();
    }
    #v = seed;
    set #a(v) {
      this.#v = v;
    }
    #m() {
      return super.base + this.#a;
    }
    get #a() {
      return this.#v;
    }
    capture() {
      return this.#m;
    }
    bump() {
      this.#a++;
    }
    has(o) {
      return #m in o;
    }
  };
let A = make(3), B = make(4), a = new A(), b = new B(), m = a.capture();
class Substitute {
  constructor(o) {
    return o;
  }
}
class Stamp extends Substitute {
  #self() {
    return this;
  }
  static ok(o) {
    return o.#self() === o;
  }
}
new Stamp(Stamp);
Promise.resolve().then(() => a.bump());
