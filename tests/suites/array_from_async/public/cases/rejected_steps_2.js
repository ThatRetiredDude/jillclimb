var ok = false, token = {}, calls = 0;
var src = {
  next() {
    return Promise.reject(token);
  },
  return() {
    calls++;
    throw 9;
  },
};
src[Symbol.asyncIterator] = function() {
  return this;
};
Array.fromAsync(src).then(null, e => {
  ok = e === token && calls === 0;
});
!ok && calls === 0;
