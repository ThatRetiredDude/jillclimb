function f(a = () => arguments.length) {
  let arguments;
  return a();
}
f(undefined, 9);
