var log = "";
var first, second;
try {
  Intl.DateTimeFormat("en", {
    hour12: true,
    get hourCycle() {
      log += "a";
      return {
        toString() {
          log += "b";
        },
      };
    },
    get timeZone() {
      throw 1;
    },
  });
} catch (err) {
  first = err;
}
try {
  Intl.DateTimeFormat("en", {
    year: "numeric",
    get dateStyle() {
      log += "c";
      return "short";
    },
    get timeStyle() {
      log += "d";
      return "long";
    },
  });
} catch (err) {
  second = err;
}
first instanceof RangeError && second instanceof TypeError && log === "abcd";
