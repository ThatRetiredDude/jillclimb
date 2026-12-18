var date = new Date(0), log = "", first = "fr";
var locales = { length: 2 };
Object.defineProperty(locales, "0", {
  get: function() {
    log += "a";
    locales[1] = {
      toString() {
        log += "b";
        return "eng-US-u-hc-h24";
      },
    };
    return first;
  },
});
var options = {
  get localeMatcher() {
    log += "c";
    date.setTime(3000);
    return "lookup";
  },
  get hour12() {
    log += "d";
    return {
      valueOf() {
        throw 1;
      },
    };
  },
  get hourCycle() {
    log += "e";
    return {
      toString() {
        log += "f";
        return "h23";
      },
    };
  },
  get timeZone() {
    log += "g";
    return "America/New_York";
  },
  get fractionalSecondDigits() {
    log += "h";
    return {
      valueOf() {
        log += "i";
        return 1;
      },
    };
  },
  hour: "numeric",
  minute: "numeric",
  second: "numeric",
};
var french = date.toLocaleTimeString(locales, options);
var matched = date.getTime() === 3000 && log === "abcdefghi"
  && french === "7:00:00,0 PM";
date.setTime(0);
log = "";
first = "qaa";
var fallback = date.toLocaleTimeString(locales, options);
matched && date.getTime() === 3000 && log === "abcdefghi"
  && fallback === "7:00:00.0 PM";
