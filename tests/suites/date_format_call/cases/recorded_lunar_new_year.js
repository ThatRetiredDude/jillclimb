var lunar = Intl.DateTimeFormat("en-u-ca-chinese");
var iso = Intl.DateTimeFormat("en-u-ca-iso8601", { dateStyle: "full" });
var t = Date.UTC(2030, 1, 3);
lunar.format(t) === "1/1/2030" && lunar.format(t - 1) === "12/30/2029"
  && iso.format(t) === "2030 February 3, Sunday";
