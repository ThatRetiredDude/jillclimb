let target = {}, pair = Proxy.revocable(target, {}), proxy = pair.proxy;
let calls = 0, token = {}, thrown;
class Substitute {
  constructor(o) {
    return o;
  }
}
class Stamp extends Substitute {
  #seed = ++calls;
  #missing = this.#stop();
  #stop() {
    throw token;
  }
  get #read() {
    return this.#seed;
  }
  set #write(n) {
    this.#seed = n;
  }
  static test(o) {
    let failures = 0;
    try {
      o.#write;
    } catch (e) {
      if (e instanceof TypeError) failures++;
    }
    try {
      o.#read = 0;
    } catch (e) {
      if (e instanceof TypeError) failures++;
    }
    o.#write = o.#read + 9;
    return failures === 2 && o.#read === 10
      && (#stop in o) && !(#missing in o) && !(#seed in target);
  }
}
try {
  new Stamp(proxy);
} catch (e) {
  thrown = e;
}
pair.revoke();
