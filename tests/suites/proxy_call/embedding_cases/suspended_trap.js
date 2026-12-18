const marker = {};
function f() {
  throw 1;
}
const pair = Proxy.revocable(f, {
  get apply() {
    pair.revoke();
    return defer;
  },
});
let valid = false;
try {
  const result = Reflect.apply(pair.proxy, 17, [marker, 9]);
  valid = result[0] === marker && result[1] === 9;
} catch (e) {
  valid = false;
}
valid;
