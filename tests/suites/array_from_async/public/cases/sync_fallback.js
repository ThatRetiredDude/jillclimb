var ok = false, a = [Promise.resolve(40), 2], self = {};
a[Symbol.asyncIterator] = null;
Array.fromAsync(a, function(v, i) {
  if (this !== self || arguments.length !== 2) throw 1;
  return Promise.resolve(v + i);
}, self).then(v => {
  ok = v.length === 2 && v[0] === 40 && v[1] === 3;
});
!ok;
