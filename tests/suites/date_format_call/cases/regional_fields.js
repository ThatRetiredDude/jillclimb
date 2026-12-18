const D = Intl.DateTimeFormat;
const time = Date.UTC(2025, 0, 5, 3, 4, 5);
const opts = {
  weekday: "short",
  month: "long",
  day: "numeric",
  timeZone: "UTC",
};
const date = new Date(time);
const iso = Temporal.PlainDate.from("2025-01-05");
const japanese = D("ja", {
  dateStyle: "full",
  timeStyle: "full",
  timeZone: "UTC",
});
const lunar = D("zh-u-ca-chinese", { year: "numeric", timeZone: "UTC" });
const years = lunar.formatToParts(time);
const parts = japanese.formatRangeToParts(time, time + 86400000);
date.toLocaleDateString("de-AT", opts) === "So., 5. Jänner"
  && iso.toLocaleString("de", opts) === "So., 5. Januar"
  && D("fr", opts).format(time) === "dim. 5 janvier"
  && japanese.format(time) === "2025年1月5日日曜日 3時04分05秒 協定世界時"
  && parts.map(p => p.value).join("")
    === japanese.formatRange(time, time + 86400000)
  && parts.some(p =>
    p.type === "literal" && p.source === "shared" && p.value === "～"
  )
  && lunar.format(time) === "2024甲辰年"
  && years.map(p => p.type).join() === "relatedYear,yearName,literal"
  && years.map(p => p.value).join("") === lunar.format(time);
