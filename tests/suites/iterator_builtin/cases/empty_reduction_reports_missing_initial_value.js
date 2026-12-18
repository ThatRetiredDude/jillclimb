let log = "";
const get = {
  next() {
    log += "n";
    return {
      done: true,
      get value() {
        throw 1;
      },
    };
  },
  return() {
    log += "r";
    throw 2;
  },
};
const f = function() {
  throw 3;
};
let missing;
try {
  Iterator.prototype.reduce.call(get, f);
} catch (e) {
  missing = e;
}
missing instanceof TypeError
  && missing.message.includes("needs an initial value")
  && Iterator.prototype.reduce.call(get, f, undefined) === undefined
  && log === "nn";
