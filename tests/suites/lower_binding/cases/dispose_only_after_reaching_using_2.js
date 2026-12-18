let saved;
function f() {
  saved = () => r;
  return 1;
  using r = null;
}
f();
try {
  saved();
} catch (e) {
  e instanceof ReferenceError;
}
