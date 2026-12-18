function f({ x }) {
  arguments[0] = 42;
  return x;
}
f({ x: 6 });
