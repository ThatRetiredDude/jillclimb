let runs = 0, bound = false;
class A {
  constructor(o) {
    return o;
  }
}
class C extends A {
  first = (runs++, this.#one() === this.#two());
  #one() {
    return this;
  }
  #two() {
    return this;
  }
  constructor(o) {
    try {
      super(o);
    } catch (e) {
      bound = e.name === "TypeError" && this === o;
    }
  }
  static has(o) {
    return #one in o && #two in o;
  }
}
let empty = !C.has(C) && !C.has(C.prototype);
let x = new C(C), y = new C(C);
empty && x === C && y === C && C.has(C) && C.first && runs === 1 && bound;
