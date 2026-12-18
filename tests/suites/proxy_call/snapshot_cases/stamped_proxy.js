let count = 0, nt;
class Base {
  constructor(obj) {
    nt = () => new.target;
    return obj;
  }
}
class Stamp extends Base {
  #item = (++count, this);
  static has(obj) {
    return #item in obj;
  }
  static read(obj) {
    return obj.#item;
  }
  static write(obj, value) {
    obj.#item = value;
  }
}
const raw = Object.freeze({});
const pair = Proxy.revocable(raw, {
  has() {
    throw 1;
  },
  get() {
    throw 2;
  },
  defineProperty() {
    throw 3;
  },
});
const alt = Proxy.revocable(function() {}, {
  get(t, k) {
    if (k !== "prototype") throw 4;
    alt.revoke();
    return {};
  },
});
const result = Reflect.construct(Stamp, [pair.proxy], alt.proxy);
const peek = nt;
peek() === alt.proxy && Stamp.read(result) === pair.proxy && !Stamp.has(raw);
