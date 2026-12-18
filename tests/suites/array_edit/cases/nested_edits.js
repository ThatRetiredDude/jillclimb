var n = 96, a = [1];
var o = new Proxy(a, {
  set(t, k, v) {
    if (--n > 0) Array.prototype.fill.call(o, v);
    t[k] = v;
    return true;
  },
});
try {
  Array.prototype.fill.call(o, 7);
  n === 0 && a[0] === 7;
} catch (e) {
  false;
}
