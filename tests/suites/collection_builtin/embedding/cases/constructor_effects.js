let trace = 0, marker = {}, original = Map.prototype.set, caught = false;
Map.prototype.set = function(k, v) {
  if (k !== marker || v !== 2) throw null;
  trace = trace * 10 + 5;
  throw marker;
};
let pair = {
  get 0() {
    trace = trace * 10 + 3;
    return marker;
  },
  get 1() {
    trace = trace * 10 + 4;
    return 2;
  },
};
let seq = {
  next() {
    trace = trace * 10 + 2;
    return { value: pair };
  },
  return() {
    trace = trace * 10 + 6;
    throw null;
  },
};
seq[Symbol.iterator] = () => {
  trace = 1;
  Map.prototype.set = original;
  return seq;
};
try {
  new Map(seq);
} catch (e) {
  caught = e === marker;
}
caught && trace === 123456;
