let g = child().global, descriptor;
const handler = {
  apply(t, v, args) {
    return args;
  },
  construct(t, args) {
    return args;
  },
  defineProperty(t, k, d) {
    descriptor = d;
    return Reflect.defineProperty(t, k, d);
  },
};
const pair = g.Proxy.revocable(function() {}, handler), p = pair.proxy;
const proto = Object.getPrototypeOf;
function verify(realm) {
  const R = realm.Reflect,
    array = realm.Array.prototype,
    object = realm.Object.prototype;
  const args = R.apply(p, null, [17]), ctorArgs = R.construct(p, [18]);
  const key = realm.Symbol();
  R.defineProperty(p, key, { value: 19 });
  const read = R.getOwnPropertyDescriptor(p, key), keys = R.ownKeys(p);
  return proto(args) === array && args[0] === 17
    && proto(ctorArgs) === array && ctorArgs[0] === 18
    && proto(descriptor) === object && descriptor.value === 19
    && proto(read) === object && read !== descriptor && read.value === 19
    && proto(keys) === array && keys[keys.length - 1] === key;
}
g.Array !== Array && g.Object !== Object && proto(pair) === g.Object.prototype
  && proto(pair.revoke) === g.Function.prototype && verify(g)
  && verify(globalThis);
