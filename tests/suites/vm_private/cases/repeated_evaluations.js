function make(n) {
  return class {
    #n = n;
    read() {
      return this.#n;
    }
    has(x) {
      return #n in x;
    }
    add(v) {
      this.#n += v;
      return () => this.#n++;
    }
  };
}
let A = make(7), B = make(11), a = new A(), b = new B(), c = new A();
let next = a.add(2), before = next();
let hidden = a["#n"] === undefined;
a["#n"] = 99;
hidden && before === 9 && a.read() === 10 && b.read() === 11 && c.read() === 7
  && a.has(c) && !a.has(b) && !b.has(a) && !a.has(Object.create(a))
  && a["#n"] === 99;
