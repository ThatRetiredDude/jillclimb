var ok = false, token = {}, calls = 0;
var src = {
  next() {
    return { value: Promise.reject(token) };
  },
  return() {
    calls++;
    throw 9;
  },
};
src[Symbol.iterator] = function() {
  return this;
};
Array.fromAsync(src).then(null, e => {
  ok = e === token && calls === 1;
});
!ok && calls === 0;
