const D = Intl.DateTimeFormat;
const sunday = Date.UTC(2025, 0, 5);
const day = D("ja", { timeZone: "UTC", weekday: "short" });
const date = D("ja", {
  timeZone: "UTC",
  weekday: "short",
  year: "numeric",
  month: "long",
  day: "numeric",
});
const clock = D("ja", {
  timeZone: "UTC",
  hour: "numeric",
  minute: "numeric",
  hourCycle: "h11",
  dayPeriod: "long",
});
function at(minute, period, text) {
  const time = minute * 60000;
  const p = clock.formatToParts(time);
  return p.map(x => x.type).join() === "dayPeriod,hour,literal,minute"
    && p[0].value === period && p.map(x => x.value).join("") === period + text
    && clock.format(time) === period + text;
}
const p = date.formatToParts(sunday);
day.format(sunday) === "日" && date.format(sunday) === "2025年1月5日(日)"
  && p.map(x => x.type).join()
    === "year,literal,month,literal,day,literal,weekday,literal"
  && p.map(x => x.value).join("") === date.format(sunday)
  && at(-61, "夜", "10:59") && at(-60, "夜中", "11:00")
  && at(0, "夜中", "0:00") && at(1, "夜中", "0:01")
  && at(239, "夜中", "3:59") && at(240, "朝", "4:00")
  && at(720, "正午", "0:00") && at(721, "昼", "0:01");
