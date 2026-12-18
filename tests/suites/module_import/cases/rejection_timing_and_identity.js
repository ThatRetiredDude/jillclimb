let trace = "", marker = {}, intrinsic = Promise;
let spec = {
  [Symbol.toPrimitive](hint) {
    trace += hint;
    throw marker;
  },
};
let options = {
  get with() {
    trace += "unexpected";
  },
};
Promise = function() {
  throw 1;
};
let p = import((trace += "a", spec), (trace += "b", options));
if (!(p instanceof intrinsic)) throw 2;
p.catch(e => {
  if (e === marker) trace += "!";
});
trace === "abstring";
