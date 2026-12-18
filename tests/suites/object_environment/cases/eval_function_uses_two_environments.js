function f() {
  let o = {
    n: 2,
    get [Symbol.unscopables]() {
      throw 17;
    },
  };
  with (o) eval("function n(){return n}");
  delete o[Symbol.unscopables];
  return typeof n === "function" && n() === 2 && o.n === 2;
}
f();
