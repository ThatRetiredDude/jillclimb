const d = Temporal.Duration.from("PT1M1.239S");
Object.defineProperty(d, "days", {
  get() {
    throw 17;
  },
});
Intl.DurationFormat = function() {
  throw 19;
};
f.format(d) === "0:01:01.23"
  && d.toLocaleString("en", { style: "digital" }) === "0:01:01.239";
