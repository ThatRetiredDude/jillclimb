const original = TypeError;
TypeError = function() {
  throw 1;
};
function verify(keyed, first) {
  let trace = "", helper;
  function input(name) {
    return {
      next() {
        trace += name;
        return {
          done: name === (first ? "a" : "b"),
          get value() {
            trace += "v";
            return undefined;
          },
        };
      },
      get return() {
        trace += "r" + name;
        if (name === "c") {
          try {
            helper.next();
          } catch (error) {
            if (Object.getPrototypeOf(error) === original.prototype)
              trace += "x";
          }
          throw 2;
        }
        return function() {
          trace += "t";
          throw 3;
        };
      },
    };
  }
  const a = input("a"), b = input("b"), c = input("c");
  const options = { mode: "strict" };
  helper = keyed
    ? Iterator.zipKeyed({ a, b, c }, options)
    : Iterator.zip([a, b, c], options);
  try {
    helper.next();
  } catch (error) {
    const d = Object.getOwnPropertyDescriptor(error, "message");
    return Object.getPrototypeOf(error) === original.prototype
      && !d.enumerable && d.configurable && d.writable
      && d.value === "strict zip: iterators have different lengths"
      && helper.next().done && helper.return().done
      && trace === (first ? "abrcxrbt" : "avbrcxrat");
  }
  return false;
}
verify(true, true) && verify(true, false) && verify(false, true)
  && verify(false, false);
