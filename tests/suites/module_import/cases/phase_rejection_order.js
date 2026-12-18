let trace = "", marker = {}, intrinsic = Promise;
let source = {
  [Symbol.toPrimitive](hint) {
    trace += hint;
    throw marker;
  },
};
let deferred = {
  toString() {
    trace += "c";
    return "dep";
  },
};
let options = {
  get with() {
    trace += "d";
    return {
      get first() {
        trace += "e";
        return 1;
      },
      get last() {
        trace += "f";
        throw marker;
      },
    };
  },
};
Promise = function() {
  throw 1;
};
let a = import.source(source);
let b = import.defer((trace += "a", deferred), (trace += "b", options));
a.catch(e => {
  if (e === marker) trace += "A";
});
b.catch(e => {
  if (e === marker) trace += "B";
});
import.source(Symbol()).catch(e => {
  if (e instanceof TypeError) trace += "C";
});
import.defer("dep", null).catch(e => {
  if (e instanceof TypeError) trace += "D";
});
a instanceof intrinsic && b instanceof intrinsic && trace === "stringabcdef";
