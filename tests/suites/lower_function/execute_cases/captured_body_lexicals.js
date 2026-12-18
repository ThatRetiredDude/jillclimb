function f(x = 3) {
  var x;
  function g() {
    return y;
  }
  let y = x;
  try {
    let y = 99;
    throw 4;
  } catch (e) {
    return g() + y + e;
  }
}
f();
