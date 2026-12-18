var n = 0;
Promise.resolve(1).then(function(v) {
  n = v;
});
n;
