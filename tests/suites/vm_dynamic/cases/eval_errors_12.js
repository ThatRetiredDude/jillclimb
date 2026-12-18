function f() {
  try {
    eval("throw 21");
  } catch (e) {
    return e * 2;
  }
}
f();
