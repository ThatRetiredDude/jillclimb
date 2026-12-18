let calls = 0, duplicate = false, receiver = Object.freeze({});
class Substitute {
  constructor(o) {
    return o;
  }
}
class Stamp extends Substitute {
  #value = ++calls;
  static read(o) {
    return o.#value;
  }
}
new Stamp(receiver);
try {
  new Stamp(receiver);
} catch (e) {
  duplicate = e instanceof TypeError;
}
duplicate && calls === 2 && Stamp.read(receiver) === 1;
