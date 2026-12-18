const rev = Proxy.revocable(
  {},
  {
    get() {
      rev.revoke();
      return 1;
    },
  },
);
try {
  Temporal.PlainTime.from(rev.proxy);
  false;
} catch (e) {
  e instanceof TypeError;
}
