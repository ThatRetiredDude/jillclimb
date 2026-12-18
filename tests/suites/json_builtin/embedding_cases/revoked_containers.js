const closed = Proxy.revocable([], {});
const open = new Proxy(closed.proxy, {});
closed.revoke();
let trace = "";
const space = new Number(0);
space.valueOf = function() {
  trace += "S";
  return 0;
};
try {
  JSON.stringify(null, open, space);
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
  trace += "K";
}
try {
  JSON.parse("[1,2]", function(k, v) {
    trace += k;
    this[1] = open;
    return v;
  });
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
  trace += "P";
}
const fn = Proxy.revocable(function() {}, {});
fn.revoke();
try {
  JSON.stringify(null, fn.proxy, space);
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
  trace += "F";
}
trace === "K0PSF" && JSON.stringify([3]) === "[3]";
