let target = Object.freeze({ x: 1 });
let r = Proxy.revocable(target, {
  get ownKeys() {
    r.revoke();
    return () => ["x"];
  },
});
let keys = Reflect.ownKeys(r.proxy);
try {
  Reflect.ownKeys(r.proxy);
  false;
} catch (e) {
  e instanceof TypeError && keys.length === 1 && keys[0] === "x";
}
