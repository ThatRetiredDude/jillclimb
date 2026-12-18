const other = create(), receiver = {};
let args, actual, called = false, refused, revoked;
const trapped = new Proxy(other.Number, {
  apply(t, r, a) {
    actual = r;
    args = a;
    return a[0];
  },
});
const lazy = new Proxy(other.Number, {
  get apply() {
    called = true;
  },
});
const pair = Proxy.revocable(other.Number, {});
const src = Promise.resolve(7);
const chained = src.then(new Proxy(trapped.bind(receiver), {}));
src.then(lazy).then(undefined, e => {
  refused = e;
});
src.then(pair.proxy).then(undefined, e => {
  revoked = e;
});
pair.revoke();
chained;
