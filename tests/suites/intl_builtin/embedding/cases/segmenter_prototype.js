const S = Intl.Segmenter, sentinel = {}, custom = Object.create(S.prototype);
let trace = "";
const locales = {
  get length() {
    trace += "L";
    return 0;
  },
};
const options = {
  get granularity() {
    trace += "G";
    return "word";
  },
};
function make(value) {
  const rev = Proxy.revocable(function() {}, {
    get(target, key, receiver) {
      if (key !== "prototype" || receiver !== rev.proxy) throw 1;
      trace += "P";
      rev.revoke();
      if (value === sentinel) throw sentinel;
      return value;
    },
  });
  return Reflect.construct(S, [locales, options], rev.proxy);
}
try {
  make(sentinel);
  throw 2;
} catch (e) {
  if (e !== sentinel) throw e;
}
try {
  make(42);
  throw 3;
} catch (e) {
  if (!(e instanceof TypeError)) throw e;
}
const s = make(custom);
Object.getPrototypeOf(s) === custom
  && s.resolvedOptions().granularity === "word"
  && trace === "PPPLG";
