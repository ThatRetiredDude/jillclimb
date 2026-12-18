function Other() {}
const saved = Intl.DurationFormat.prototype;
Object.defineProperty(Object.prototype, "style", {
  get() {
    return "narrow";
  },
});
const f = Reflect.construct(Intl.DurationFormat, ["en"], Other);
Object.getPrototypeOf(f) === Other.prototype
  && saved.format.call(f, "PT2S") === "2 sec"
  && new Intl.DurationFormat("en", {}).format("PT2S") === "2s";
