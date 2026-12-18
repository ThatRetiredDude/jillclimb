log = "";
const u = Temporal.ZonedDateTime.from(z).with({
  get calendar() {
    log += "c";
  },
  get timeZone() {
    log += "t";
  },
  get hour() {
    return n("H", 2);
  },
  get minute() {
    return n("m", 7);
  },
});
log === "ctH.m." && u.minute === 7;
