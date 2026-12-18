function f() {
  let x = { n: 4 };
  return eval("(x.n = 7)") + eval("x.n++");
}
f();
