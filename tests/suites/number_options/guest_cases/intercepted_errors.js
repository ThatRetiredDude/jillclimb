var sentinel = {}, events = "";
var locales = new Proxy(["en", "bad_tag"], {
  has(target, key) {
    events += "h" + key;
    if (key === "1") throw sentinel;
    return true;
  },
});
var options = new Proxy(
  {},
  {
    get() {
      throw 1;
    },
  },
);
function check() {
  try {
    Intl.NumberFormat(locales, options);
    return false;
  } catch (e) {
    if (e !== sentinel || events !== "h0h1") return false;
  }
  try {
    Intl.NumberFormat(new Proxy(["en", "bad_tag"], {}), options);
    return false;
  } catch (e) {
    if (!(e instanceof RangeError)) return false;
  }
  var p = Proxy.revocable(
    {},
    {
      get(target, key) {
        events += key;
        p.revoke();
      },
    },
  );
  events = "";
  try {
    Intl.NumberFormat("en", p.proxy);
    return false;
  } catch (e) {
    return e instanceof TypeError && events === "localeMatcher";
  }
}
check();
