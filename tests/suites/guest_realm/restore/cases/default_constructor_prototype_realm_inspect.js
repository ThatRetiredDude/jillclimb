function revoked(ctor) {
  const pair = Proxy.revocable(function() {}, {
    get() {
      pair.revoke();
      return null;
    },
  });
  try {
    Reflect.construct(ctor, [], pair.proxy);
  } catch (e) {
    return Object.getPrototypeOf(e);
  }
}
const a = Reflect.construct(implicit, [], target);
const first = parent;
const b = Reflect.construct(explicit, [], target);
reads === 2 && first === owner.Array.prototype && parent === Array.prototype
  && a.field === owner && Object.getPrototypeOf(a) === Object.prototype
  && Object.getPrototypeOf(b) === Object.prototype
  && revoked(implicit) === owner.TypeError.prototype
  && revoked(explicit) === TypeError.prototype;
