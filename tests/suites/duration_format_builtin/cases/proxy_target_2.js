const rev = Proxy.revocable(Other, {
  get() {
    rev.revoke();
    return 1;
  },
});
try {
  Reflect.construct(Intl.DurationFormat, [locales], rev.proxy);
  false;
} catch (e) {
  e instanceof TypeError && log === "prototypeL";
}
