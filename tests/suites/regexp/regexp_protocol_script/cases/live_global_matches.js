let log = "", count = 0;
const rx = {
  get flags() {
    log += "F";
    return {
      toString() {
        log += "T";
        return "?vg";
      },
    };
  },
  lastIndex: 9,
  exec(s) {
    if (s !== "🐛" || this.lastIndex !== 0) throw 1;
    log += "A";
    return {
      get 0() {
        log += "W";
        Object.defineProperty(rx, "flags", { value: "" });
        rx.exec = second;
        rx.lastIndex = {
          valueOf() {
            log += "N";
            return 0.8;
          },
        };
        return "";
      },
    };
  },
};
function second(s) {
  if (s !== "🐛" || this.lastIndex !== 2) throw 2;
  log += "B";
  count++;
  if (count === 1) return { 0: 1755 };
  return null;
}
const a = RegExp.prototype[Symbol.match].call(rx, "🐛");
a.length === 2 && a[0] === "" && a[1] === "1755" && log === "FTAWNBB";
