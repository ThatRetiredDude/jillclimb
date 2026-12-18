let s = "A\ud800\udc00B", log = "";
let start = {
  valueOf() {
    log += "s";
    return -2.9;
  },
};
let end = {
  valueOf() {
    log += "e";
    return undefined;
  },
};
s.slice(start, end) === "" && log === "se"
  && s.slice(-2, undefined) === "\udc00B"
  && s.substr(-2, 1) === "\udc00"
  && s.at(start) === Array.prototype.at.call(s, start)
  && s.at(-2) === "\udc00" && log === "sess"
  && s.at(-Infinity) === undefined && s.at(Infinity) === undefined
  && s.slice(-1e100, 1e100) === s
  && s.substring(2, -1) === "A\ud800" && s.startsWith("A", -2);
