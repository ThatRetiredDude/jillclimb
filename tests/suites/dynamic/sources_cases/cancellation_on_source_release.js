try {
  eval("let x=");
} catch (e) {
  e instanceof SyntaxError && 42;
}
