export const value = 42;
function current() {
  return import.meta;
}
access = eval("() => current()");
if (eval("this") !== undefined) throw 1;
try {
  eval("import.meta");
  throw 2;
} catch (e) {
  if (!(e instanceof SyntaxError)) throw e;
}
try {
  Function("return import.meta");
  throw 3;
} catch (e) {
  if (!(e instanceof SyntaxError)) throw e;
}
saved = current();
saved.value = value;
