let other = child(), log = "", copies = [];
function schedule(callee, owner, name) {
  let b = new owner.ArrayBuffer(4, { maxByteLength: 8 });
  let view = new owner.Uint8Array(b, 1), alias = new owner.Uint8Array(b, 1, 3);
  view[2] = 7;
  Promise.resolve().then(() => {
    let index = {
      valueOf() {
        log += name + "i";
        b.resize(8);
        return -1.9;
      },
    };
    let value = {
      valueOf() {
        log += name + "v";
        return 42;
      },
    };
    let replace = callee.Uint8Array.prototype.with;
    let result = replace.call(view, index, value);
    if (
      Object.getPrototypeOf(result) !== callee.Uint8Array.prototype
      || Object.getPrototypeOf(result.buffer) !== callee.ArrayBuffer.prototype
      || result.length !== 3 || result[2] !== 42 || alias[2] !== 7
      || view.buffer !== alias.buffer || result.buffer === alias.buffer
    )
      throw "copy";
    let shrink = {
      valueOf() {
        log += name + "s";
        b.resize(0);
        return 11;
      },
    };
    let error;
    try {
      replace.call(alias, 0, shrink);
    } catch (e) {
      error = e;
    }
    if (!error || Object.getPrototypeOf(error) !== callee.RangeError.prototype)
      throw "range";
    let start = {
      valueOf() {
        log += name + "t";
        return -2;
      },
    };
    if (
      callee.String.prototype.slice.call("X\ud800\udc00Y", start) !== "\udc00Y"
    )
      throw "slice";
    copies.push(result);
  }).catch(e => {
    log += "!" + String(e);
  });
}
schedule(globalThis, other, "A");
schedule(other, globalThis, "B");
log === "";
