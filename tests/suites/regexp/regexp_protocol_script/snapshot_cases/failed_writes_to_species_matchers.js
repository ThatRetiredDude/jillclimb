(function() {
  const input = "a🐛";
  function iterator(matcher, start) {
    const source = {
      flags: "gu",
      lastIndex: start,
      constructor: {
        [Symbol.species]: function() {
          return matcher;
        },
      },
    };
    const it = RegExp.prototype[Symbol.matchAll].call(source, input);
    Object.defineProperty(matcher, "lastIndex", { writable: false });
    return it;
  }
  function rejects(it) {
    try {
      it.next();
    } catch (e) {
      return e instanceof TypeError;
    }
    return false;
  }
  const sticky = /(a)/y;
  const plain = /(?=(a))/;
  const tracking = iterator(sticky, 0);
  const advancing = iterator(plain, 1);
  const hit = { 0: "retry" };
  let phase = 0;
  return function() {
    if (phase === 0) {
      if (!/(old)/.test("old") || !rejects(tracking) || RegExp.$1 !== "old")
        return false;
      phase = 1;
      return rejects(advancing) && RegExp.$1 === "a" && RegExp.lastMatch === ""
        && RegExp.input === input && plain.lastIndex === 1
        && sticky.lastIndex === 0;
    }
    if (phase === 1) {
      if (RegExp.$1 !== "a" || !rejects(tracking) || !rejects(advancing))
        return false;
      sticky.exec = plain.exec = function(s) {
        if (s !== input || (this !== sticky && this !== plain)) throw 1;
        return hit;
      };
      phase = 2;
      return tracking.next().value === hit && advancing.next().value === hit;
    }
    plain.exec = () => null;
    if (!advancing.next().done || tracking.next().value !== hit) return false;
    plain.exec = () => {
      throw 2;
    };
    return advancing.next().done && plain.lastIndex === 1
      && sticky.lastIndex === 0;
  };
})();
