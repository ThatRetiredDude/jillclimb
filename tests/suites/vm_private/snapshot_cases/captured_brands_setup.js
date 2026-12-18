let make = seed =>
  class {
    static #count = seed;
    #n = seed;
    #value;
    set(x) {
      this.#value = x;
    }
    capture() {
      return () => this.#value;
    }
    count() {
      return ++this.#n;
    }
    static has(x) {
      this.#count++;
      return #value in x;
    }
    static count() {
      return this.#count;
    }
  };
let A = make(2), B = make(3), a = new A(), b = new B();
let x = { self: a }, get = a.capture();
a.set(x);
b.set(123456789012345678901n);
