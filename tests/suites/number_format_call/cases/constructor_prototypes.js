function target() {}
function check(ctor, key) {
  var marker = Object.create(ctor.prototype);
  var events = "";
  var options = {};
  Object.defineProperty(options, key, {
    get: function() {
      events += "o";
    },
  });
  function create(result, revoke) {
    var pair = Proxy.revocable(target, {
      get(obj, name, receiver) {
        if (obj !== target || name !== "prototype" || receiver !== pair.proxy)
          throw false;
        events += "p";
        if (revoke) pair.revoke();
        return result;
      },
    });
    return Reflect.construct(ctor, ["en", options], pair.proxy);
  }
  var own = create(marker, true);
  var standard = create(null, false);
  try {
    create(null, true);
    return false;
  } catch (e) {
    if (!(e instanceof TypeError)) return false;
  }
  return events === "popop" && Object.getPrototypeOf(own) === marker
    && Object.getPrototypeOf(standard) === ctor.prototype
    && own.resolvedOptions().locale === "en";
}
check(Intl.NumberFormat, "style") && check(Intl.PluralRules, "type");
