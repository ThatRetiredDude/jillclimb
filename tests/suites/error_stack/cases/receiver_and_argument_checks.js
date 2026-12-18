const d = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
const revoked = Proxy.revocable(Error(), {});
revoked.revoke();
let count = 0;
try {
  d.get.call(0);
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  d.set.call(null, "x");
} catch (e) {
  if (e instanceof TypeError) count++;
}
try {
  d.set.call(Error.prototype, "x");
} catch (e) {
  if (e instanceof TypeError) count++;
}
const p = new Proxy(
  {},
  {
    getOwnPropertyDescriptor() {
      throw 1;
    },
  },
);
try {
  d.set.call(p, {
    toString() {
      throw 2;
    },
  });
} catch (e) {
  if (e instanceof TypeError) count++;
}
count === 4 && d.get.call(revoked.proxy) === undefined;
