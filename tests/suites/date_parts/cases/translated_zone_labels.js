function formatter(locale, name) {
  return Intl.DateTimeFormat(locale, {
    timeZone: "Europe/Vienna",
    timeZoneName: name,
    hour: "numeric",
    minute: "numeric",
  });
}
const t = Date.UTC(2024, 2, 31, 1);
const de = formatter("de-AT", "short");
const zh = formatter("zh", "long");
const labels = zh.formatRangeToParts(t - 1, t).filter(p =>
  p.type === "timeZoneName"
);
de.format(t - 1) === "01:59 MEZ" && de.format(t) === "03:00 MESZ"
  && zh.format(t) === "中欧夏令时间 03:00"
  && labels.length === 2 && labels[0].value === "中欧标准时间"
  && labels[0].source === "startRange" && labels[1].source === "endRange"
  && formatter("ja", "shortGeneric").format(t) === "3:00 オーストリア時間"
  && formatter("fr", "short").format(t) === "03:00 UTC+2"
  && Intl.DateTimeFormat("fr", {
    timeZone: "-03:00",
    timeZoneName: "longOffset",
  })
    .format(0).endsWith("UTC−03:00")
  && Intl.DateTimeFormat("de", { timeZone: "UTC", timeZoneName: "shortOffset" })
    .format(0).endsWith("GMT+0");
