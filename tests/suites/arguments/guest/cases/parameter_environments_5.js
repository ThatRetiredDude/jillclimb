function f(x, y = arguments[0]) {
  x = 3;
  arguments[0] = 10;
  return x + y;
}
f(7);
