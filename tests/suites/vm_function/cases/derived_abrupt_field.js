let calls = 0, log = "", seen, error;
class A {
  constructor() {
    calls++;
  }
}
class C extends A {
  x = (log += "x");
  y = (() => {
    log += "y";
    throw 23;
  })();
  z = (log += "z");
  constructor() {
    try {
      super();
    } catch (e) {
      if (e === 23) seen = this;
    }
    try {
      super();
    } catch (e) {
      error = e.name;
    }
  }
}
let c = new C();
seen === c && calls === 2 && error === "ReferenceError" && log === "xy"
  && c.x === "x" && !("y" in c) && !("z" in c);
