var calls = 0, result = { 0: 1 };
var r = {
  global: true,
  exec() {
    return ++calls === 1 ? result : null;
  },
};
RegExp.prototype[Symbol.match].call(r, "") === result && calls === 1;
