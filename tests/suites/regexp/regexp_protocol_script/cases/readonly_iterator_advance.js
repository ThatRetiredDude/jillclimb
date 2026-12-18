function step(matcher, guest) {
  const rx = /x/g;
  rx.constructor = {
    [Symbol.species]: function() {
      return matcher;
    },
  };
  const it = rx[Symbol.matchAll]("q");
  if (guest)
    matcher.exec = function(text) {
      return RegExp.prototype.exec.call(this, text);
    };
  Object.defineProperty(matcher, "lastIndex", { writable: false });
  if (!/(old)/.test("old")) throw 1;
  for (let i = 0; i < 2; ++i) {
    let caught = false;
    try {
      it.next();
    } catch (e) {
      caught = e instanceof TypeError;
    }
    if (!caught || matcher.lastIndex !== 0) throw 2;
  }
  return RegExp.$1;
}
step(/(?=(q))/g, false) === "old" && step(/(?=(q))/g, true) === "old"
  && step(/(?=(q))/, false) === "q" && step(/(?=(q))/, true) === "q";
