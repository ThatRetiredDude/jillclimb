function* define(n) {
  return class C {
    #x = 17;
    [yield eval("o => #x in o ? o.#x + ++n + arguments[0] : C")]() {}
  };
}
const one = define(3), two = define(7);
const f = one.next().value, g = two.next().value;
function pending(read) {
  try {
    read({});
    return false;
  } catch (e) {
    return e instanceof ReferenceError;
  }
}
pending(f) && pending(g);
