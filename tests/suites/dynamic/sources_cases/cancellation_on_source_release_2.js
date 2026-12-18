try {
  Function("a) { return a; } function f(", "return 13");
} catch (e) {
  e instanceof SyntaxError && 42;
}
