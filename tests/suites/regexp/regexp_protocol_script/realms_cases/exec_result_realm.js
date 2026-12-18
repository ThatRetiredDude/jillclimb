const F = create(), rx = new F.RegExp("(a)", "d");
const match = RegExp.prototype[Symbol.match];
const direct = rx.exec("ab");
const dynamic = match.call(rx, "ab");
rx.exec = null;
const fallback = match.call(rx, "ab");
direct instanceof F.Array && direct[1] === "a"
  && dynamic instanceof F.Array && dynamic[1] === "a"
  && dynamic.indices[1] instanceof F.Array && dynamic.indices[1][1] === 1
  && fallback instanceof Array && fallback[1] === "a"
  && fallback.indices[1] instanceof Array && fallback.indices[1][0] === 0;
