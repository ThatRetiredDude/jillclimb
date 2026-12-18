function f() {
  let x = { n: 4 };
  return eval("17; if (false) x.n++") === undefined ? 1 : 0;
}
f();
