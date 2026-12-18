const held = Proxy.revocable(Other, {
  get() {
    held.revoke();
    return proto;
  },
});
Object.getPrototypeOf(Reflect.construct(Intl.DurationFormat, [], held.proxy))
  === proto;
