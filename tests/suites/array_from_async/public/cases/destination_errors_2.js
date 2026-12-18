var ok = false, calls = 0, token = {};
var src = {
  next() {
    return { done: true };
  },
  return() {
    calls++;
    return {};
  },
};
function C() {
  return {
    set length(v) {
      throw token;
    },
  };
}
src[Symbol.asyncIterator] = function() {
  return this;
};
Array.fromAsync.call(C, src).then(null, e => {
  ok = e === token && calls === 0;
});
!ok;
