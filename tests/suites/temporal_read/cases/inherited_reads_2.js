log = "";
const delta = new Proxy(
  { days: 1 },
  {
    get(t, k) {
      log += k + " ";
      return t[k];
    },
  },
);
Temporal.Duration.from(delta).days === 1
  && log
    === "days hours microseconds milliseconds minutes months nanoseconds seconds weeks years ";
