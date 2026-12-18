function f(...r) {
  arguments[0] = 9;
  return r[0];
}
f(2);
