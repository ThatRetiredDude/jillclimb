var f = Intl.DateTimeFormat("en", {
  hour: "numeric",
  dayPeriod: "long",
  hourCycle: "h24",
});
var short = Intl.DateTimeFormat("en", { minute: "2-digit" });
var clock = Intl.DateTimeFormat("en", { minute: "numeric", second: "numeric" });
var precise = Intl.DateTimeFormat("en", {
  second: "2-digit",
  fractionalSecondDigits: 3,
});
var t = 62004;
f.format(t) === "24" && f.formatToParts(t).length === 1
  && f.resolvedOptions().dayPeriod === undefined
  && short.format(t) === "1" && short.resolvedOptions().minute === "numeric"
  && clock.format(t) === "01:02" && clock.resolvedOptions().minute === "2-digit"
  && precise.format(t) === "2.004"
  && precise.resolvedOptions().second === "numeric";
