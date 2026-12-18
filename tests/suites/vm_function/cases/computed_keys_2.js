function make(k) {
  return class {
    [k] = k;
  };
}
let A = make("a"), B = make("b");
let x = new A(), y = new B();
x.a === "a" && x.b === undefined && y.b === "b" && y.a === undefined;
