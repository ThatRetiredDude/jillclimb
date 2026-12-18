let wrapper, same = false;
Object.defineProperty(Number.prototype, "language", {
  get: function() {
    wrapper = this;
    this.variants = "1901";
    return "de";
  },
});
Object.defineProperty(Number.prototype, "region", {
  get: function() {
    same = this === wrapper && this.valueOf() === 7;
    return "DE";
  },
});
const loc = new Intl.Locale("en", 7);
Object.defineProperty(Object.prototype, "language", {
  get: function() {
    throw 3;
  },
});
same && loc.baseName === "de-DE-1901"
  && new Intl.Locale("fr").language === "fr";
