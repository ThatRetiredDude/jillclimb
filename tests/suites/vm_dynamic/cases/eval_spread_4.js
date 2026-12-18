function f(eval) {
  return eval(...[40, 2]);
}
f((a, b) => a + b) === 42;
