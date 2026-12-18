function f(x) {
  try {
    throw 3;
  } catch (x) {
    eval("function x(){return x}");
    if (x !== 3) return false;
  }
  return x === arguments[0] && x() === 3 && !delete x;
}
f(1);
