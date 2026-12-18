class Outer {
  #x = 12;
  capture() {
    return class {
      read = o => o.#x;
    };
  }
  shadow() {
    return class {
      [#x in this ? "outer" : "inner"] = 1;
      #x = 23;
      read() {
        return this.#x;
      }
    };
  }
}
let o = new Outer(), A = o.capture(), B = o.shadow(), b = new B();
(new A()).read(o) === 12 && b.inner === 1 && b.read() === 23;
