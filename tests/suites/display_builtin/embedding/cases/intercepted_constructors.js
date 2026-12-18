let log = "";
const tag = {
  toString() {
    log += "t";
    return "iw";
  },
};
const opts = {
  get type() {
    log += "o";
    return "region";
  },
};
const custom = {};
function target(value) {
  const pair = Proxy.revocable(function() {}, {
    get(base, key) {
      log += key;
      pair.revoke();
      return value;
    },
  });
  return pair.proxy;
}
function invoke(C, args) {
  let caught = false;
  try {
    Reflect.construct(C, args, target(0));
  } catch (e) {
    caught = e instanceof TypeError;
  }
  if (!caught) throw 1;
  return Reflect.construct(C, args, target(custom));
}
Reflect.get = function() {
  throw 2;
};
const loc = invoke(Intl.Locale, [tag]);
const names = invoke(Intl.DisplayNames, [[tag], opts]);
log === "prototypeprototypetprototypeprototypeto"
  && Object.getPrototypeOf(loc) === custom
  && Object.getPrototypeOf(names) === custom
  && Intl.Locale.prototype.toString.call(loc) === "he"
  && Intl.DisplayNames.prototype.of.call(names, 419) === "Latin America";
