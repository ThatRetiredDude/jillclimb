var locale = "en-u-ca-islamic-umalqura-hc-h24-nu-mathbold";
var fmt = Intl.DateTimeFormat(locale);
var bound = fmt.format;
var civil = Intl.DateTimeFormat(locale, { calendar: "islamicc" });
var ethiopic = Intl.DateTimeFormat("en", { calendar: "ethiopic-amete-alem" });
var regional = Intl.DateTimeFormat("de-AT-u-nu-mathbold", {
  month: "long",
  day: "numeric",
});
var display = regional.format;
