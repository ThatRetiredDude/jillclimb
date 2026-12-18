const obj = Proxy.revocable(F, {
  get() {
    obj.revoke();
    return proto;
  },
});
Object.getPrototypeOf(Reflect.construct(Temporal.PlainTime, [], obj.proxy))
  === proto;
