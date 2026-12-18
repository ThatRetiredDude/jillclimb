var saved;
Object.defineProperty(Number.prototype, "localeMatcher", {
  get: function() {
    saved = this;
    this.style = "percent";
    return "best fit";
  },
});
Object.defineProperty(Number.prototype, "signDisplay", {
  get: function() {
    if (this !== saved) throw 1;
    return "always";
  },
});
var fmt = Intl.NumberFormat("en", 42);
saved.valueOf() === 42 && fmt.format(0.5) === "+50%";
