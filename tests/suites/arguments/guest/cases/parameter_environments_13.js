function f(a = arguments) {
  var arguments = 6;
  return arguments + a.length;
}
f(undefined, 9);
