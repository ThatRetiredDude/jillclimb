let trace = "";
const a = {}, b = {}, outer = [a], inner = [b];
const receiver = {
  get method() {
    trace += "G";
    return function(x, y, z) {
      trace += "M";
      return [this, x, y, z];
    };
  },
};
function Original(x, y) {
  trace += "C";
  this.args = [new.target, x, y];
}
let obj = receiver, C = Original;
function* invoke() {
  try {
    return obj.method(...outer, new C(...inner, yield 1), yield 2);
  } finally {
    trace += "F";
  }
}
const keep = invoke(), stop = invoke();
keep.next().value === 1 && stop.next().value === 1 && trace === "GG";
