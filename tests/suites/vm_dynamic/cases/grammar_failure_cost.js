try {
  eval("({secret=1})");
} catch (e) {
  e instanceof SyntaxError;
}
