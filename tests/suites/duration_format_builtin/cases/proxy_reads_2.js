log = "";
const bag = Object.create(new Proxy(
  { seconds: 1 },
  {
    get(t, k, r) {
      if (r !== bag) throw 2;
      log += k + " ";
      return t[k];
    },
  },
));
f.format(bag) === "0:00:01"
  && log
    === "days hours microseconds milliseconds minutes months nanoseconds seconds weeks years ";
