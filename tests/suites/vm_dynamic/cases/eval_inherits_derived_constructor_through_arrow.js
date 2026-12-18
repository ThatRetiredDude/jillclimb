let trace = "";
class Base {
  constructor(n) {
    this.value = n;
    trace += "B";
  }
}
class Child extends Base {
  #n = (trace += "F", 2);
  #next = 7;
  constructor() {
    try {
      (0, eval)("super(99)");
    } catch (e) {
      if (!(e instanceof SyntaxError)) throw e;
      trace += "S";
    }
    const receiver = (() => eval("super(33)"))();
    this.same = receiver === this && eval("new.target") === Child;
  }
  sum() {
    try {
      eval("trace += 'X'; this.#other");
    } catch (e) {
      if (!(e instanceof SyntaxError)) throw e;
      trace += "P";
    }
    return eval("this.#n + this.#next + this.value");
  }
}
const child = new Child();
child.same && child.sum() === 42 && trace === "SBFP";
