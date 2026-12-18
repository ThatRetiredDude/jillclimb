function f(a, b) {
  a = 8;
  arguments[1] = 13;
  return arguments[0] + b;
}
f(5, 6);
