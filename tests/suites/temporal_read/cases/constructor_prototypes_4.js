const rev = Proxy.revocable(F, {
  get() {
    rev.revoke();
    return null;
  },
});
try {
  Reflect.construct(Temporal.PlainTime, [], rev.proxy);
  false;
} catch (e) {
  e instanceof TypeError;
}
