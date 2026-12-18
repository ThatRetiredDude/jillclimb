function f() {
  try {
    throw [1];
  } catch ([x]) {
    eval("var x=2");
    if (x !== 2) return false;
  }
  let ok = x === undefined && delete x;
  try {
    x;
  } catch (e) {
    return ok && e instanceof ReferenceError;
  }
}
f();
