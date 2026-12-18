let ok = false, trace = "", release;
const target = {}, token = {}, context = {};
const gate = new Promise(r => {
  release = r;
});
const source = {
  [Symbol.asyncIterator]() {
    return this;
  },
  get next() {
    trace += "N";
    let first = true;
    return function() {
      if (this !== source) throw token;
      if (!first) {
        trace += "D";
        return { done: true };
      }
      first = false;
      trace += "V";
      return { value: token };
    };
  },
};
function C() {
  trace += "C";
  Object.defineProperty(source, "next", {
    get() {
      throw token;
    },
  });
  return target;
}
Array.fromAsync.call(C, source, function(v, i) {
  if (this !== context || v !== token || i !== 0) throw token;
  trace += "M";
  return gate;
}, context).then(a => {
  ok = a === target && a[0] === token && a.length === 1 && trace === "NCVMRD";
});
Promise.resolve().then(() => {
  trace += "R";
  release(token);
});
!ok && trace === "NCV";
