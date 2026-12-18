let reads = 0;
function target() {
  throw 1;
}
const handler = {};
const pair = Proxy.revocable(target, handler);
Reflect.setPrototypeOf(handler, {
  get apply() {
    if (this !== handler) throw 2;
    reads++;
    pair.revoke();
    return function(f, receiver, args) {
      return this === handler && f === target && receiver === pair
        && args[0] === 7;
    };
  },
});
if (!pair.proxy(7)) throw 3;
if (pair.revoke() !== undefined || typeof pair.proxy !== "function") throw 4;
try {
  pair.proxy();
  throw 5;
} catch (e) {
  if (!(e instanceof TypeError)) throw 6;
}
reads === 1
  && Function.prototype.toString.call(pair.proxy).includes("[native code]");
