let trace = "";
const input = new Proxy(
  {},
  {
    get(t, k, r) {
      if (k !== Symbol.toPrimitive || r !== input) throw 1;
      return function(hint) {
        trace += hint;
        return 57;
      };
    },
  },
);
const p = new Proxy(/x/, {
  get(t, k, r) {
    if (k !== "exec" || r !== p) throw 2;
    trace += "E";
    return function(s) {
      if (s !== "57" || this !== p) throw 3;
      trace += "e";
      return {};
    };
  },
});
const exec = RegExp.prototype.exec;
const control = exec.call(/x/, "yx");
let threw = false;
try {
  exec.call(p, input);
} catch (e) {
  threw = e instanceof TypeError;
}
control.index === 1 && control[0] === "x" && threw
  && RegExp.prototype.test.call(p, input) && trace === "stringEe";
