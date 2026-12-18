function g() {
  f();
}
try {
  g();
} catch (x) {
  trace = trace * 10 + x;
}
trace;
