let saved;
Object.defineProperty(Number.prototype, "usage", {
  get() {
    saved = this;
    return "sort";
  },
});
Object.defineProperty(Number.prototype, "numeric", {
  get() {
    return this === saved;
  },
});
function Custom() {}
Custom.prototype = Object.create(Intl.Collator.prototype);
const c = Reflect.construct(Intl.Collator, ["en", 5], Custom);
Object.getPrototypeOf(c) === Custom.prototype
  && c.resolvedOptions().numeric && c.compare("9", "10") < 0;
