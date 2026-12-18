function inner(n) {
  if (n === 1 && !inner(2)) return false;
  let args = inner.arguments;
  if (args.length !== 1 || args[0] !== n) return false;
  args[0] = 8;
  return inner.caller === (n === 2 ? inner : outer) && inner.arguments[0] === n;
}
function outer() {
  return eval("inner(1)");
}
function read() {
  return read.caller;
}
function strict() {
  "use strict";
  let caller = read();
  return caller;
}
function throws(getter, target) {
  try {
    getter.call(target);
    return false;
  } catch (e) {
    return e instanceof TypeError;
  }
}
let get = Object.getOwnPropertyDescriptor(inner, "arguments").get;
outer() && inner.caller === null && inner.arguments === null
  && strict() === null && throws(get, strict) && throws(get, () => 1)
  && throws(get, Object) && throws(get, 0);
