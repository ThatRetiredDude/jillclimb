function g() {
  using x = {
    [Symbol.dispose]() {
      throw 19;
    },
  };
  return 5;
}
try {
  g();
} catch (e) {
  e;
}
