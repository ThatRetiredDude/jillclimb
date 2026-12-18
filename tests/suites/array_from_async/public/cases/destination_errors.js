var ok = false, calls = 0;
var src = {
  next() {
    return { value: 1 };
  },
  return() {
    calls++;
    return {};
  },
};
function C() {
  return Object.preventExtensions({});
}
src[Symbol.asyncIterator] = function() {
  return this;
};
Array.fromAsync.call(C, src).then(null, e => {
  ok = e instanceof TypeError && calls === 1;
});
!ok;
