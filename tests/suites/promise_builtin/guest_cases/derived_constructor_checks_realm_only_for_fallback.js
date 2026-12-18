let reads = 0, calls = 0;
function target(value) {
  const pair = Proxy.revocable(function() {}, {
    get(t, k, r) {
      if (r !== pair.proxy || k !== "prototype") throw 9;
      reads++;
      pair.revoke();
      return value;
    },
  });
  return pair.proxy;
}
const exec = () => {
  calls++;
};
const primitive = target(0);
let failures = 0;
try {
  Reflect.construct(Promise, [123], primitive);
} catch (e) {
  if (e instanceof TypeError && reads === 0) failures++;
}
try {
  Reflect.construct(Promise, [exec], primitive);
} catch (e) {
  if (e instanceof TypeError && reads === 1 && calls === 0) failures++;
}
const proto = {};
const p = Reflect.construct(Promise, [exec], target(proto));
failures === 2 && reads === 2 && calls === 1
  && Object.getPrototypeOf(p) === proto;
