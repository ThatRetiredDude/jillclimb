let n = 0;
Object.defineProperty(Object.prototype, "localeMatcher", {
  get() {
    if (this.valueOf() === 42) n++;
    else throw 1;
    return "best fit";
  },
});
const f = Intl.ListFormat.supportedLocalesOf;
f("en")[0] === "en" && f("en", 42)[0] === "en" && n === 1;
