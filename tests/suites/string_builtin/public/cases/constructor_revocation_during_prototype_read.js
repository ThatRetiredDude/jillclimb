var marker = {}, selected = {}, log = "";
var input = {
  toString: function() {
    log += "s";
    return 32.5;
  },
};
Reflect.get = function() {
  throw 1;
};
function attempt(value) {
  var pair = Proxy.revocable(function() {}, {
    get: function(target, key, receiver) {
      if (key !== "prototype" || receiver !== pair.proxy) throw 2;
      log += "g";
      pair.revoke();
      if (value === marker) throw marker;
      return value;
    },
  });
  return Reflect.construct(String, [input], pair.proxy);
}
var a = attempt(selected);
var bad = false, thrown = false;
try {
  attempt(7);
} catch (e) {
  bad = e instanceof TypeError;
}
try {
  attempt(marker);
} catch (e) {
  thrown = e === marker;
}
log === "sgsgsg" && bad && thrown && Object.getPrototypeOf(a) === selected
  && String.prototype.valueOf.call(a) === "32.5";
