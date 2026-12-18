(function() {
  const C = RegExp;
  const get = Object.getOwnPropertyDescriptor(C, "$1").get;
  class Derived extends RegExp {}
  const derived = new Derived("(.)");
  const it = "A!B".matchAll(/(A|B)/g);
  const re = /(?<=(X))(🐛)(?=(!))/ug;
  if (!re.test("X🐛!Z")) throw 1;
  C.input = "\uD834";
  delete C.$1;
  let phase = 0;
  return function() {
    if (phase === 0) {
      if (
        get.call(C) !== "X" || C.$2 !== "🐛" || C.$3 !== "!"
        || C.lastMatch !== "🐛" || C.lastParen !== "!" || re.lastIndex !== 3
        || C.leftContext !== "X" || C.rightContext !== "!Z" || C.$_ !== "\uD834"
      ) throw 2;
      if (it.next().value[1] !== "A" || get.call(C) !== "A") throw 3;
      if (!derived.test("z")) throw 4;
      C.$_ = true;
      phase = 1;
      return true;
    }
    if (phase === 1) {
      let caught = false;
      try {
        get.call(C);
      } catch (e) {
        caught = e instanceof TypeError;
      }
      if (!caught || C.input !== "true") throw 5;
      if (it.next().value[1] !== "B" || !it.next().done || get.call(C) !== "B")
        throw 6;
      if (!/(23)/.test(1234)) throw 7;
      phase = 2;
      return true;
    }
    return get.call(C) === "23" && C.$_ === "1234" && C.lastParen === "23"
      && C.leftContext === "1" && C.rightContext === "4";
  };
})();
