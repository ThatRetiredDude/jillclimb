let calls = 0;
const p = Proxy.revocable(
  { x: 1 },
  {
    get ownKeys() {
      if (++calls === 1) return 42;
      if (calls === 2) return () => null;
      p.revoke();
      return null;
    },
  },
);
function rejected() {
  try {
    Reflect.ownKeys(p.proxy);
    return false;
  } catch (e) {
    return e instanceof TypeError;
  }
}
if (!rejected() || !rejected()) throw 1;
const keys = Reflect.ownKeys(p.proxy);
rejected() && calls === 3 && keys.length === 1 && keys[0] === "x";
