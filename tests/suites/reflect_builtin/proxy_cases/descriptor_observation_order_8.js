let r = Proxy.revocable({}, {}), log = "";
r.revoke();
try {
  Reflect.defineProperty(
    r.proxy,
    {
      toString() {
        log += "k";
        return "x";
      },
    },
    {
      get value() {
        log += "d";
      },
    },
  );
} catch (e) {
  log += e.name;
}
log === "kdTypeError";
