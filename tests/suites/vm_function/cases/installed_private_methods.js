let make = () =>
  class {
    static first = this.#init();
    data = this.#m();
    constructor(n = this.#m()) {
      this.n = n;
    }
    #m(n = 5) {
      return n + 3;
    }
    static #init() {
      return this;
    }
    method() {
      return this.#m;
    }
    static check(o) {
      return #m in o && !(#init in o);
    }
    write() {
      try {
        this.#m = 1;
      } catch (e) {
        return e.name === "TypeError";
      }
    }
  };
let A = make(), B = make(), x = new A(), y = new A(), z = new B();
A.first === A && x.data === 8 && x.n === 8 && x.write()
  && x.method() === y.method() && x.method() !== z.method()
  && x.method().name === "#m"
  && A.check(x) && !A.check(A) && !A.check(z) && !A.check(Object.create(x));
