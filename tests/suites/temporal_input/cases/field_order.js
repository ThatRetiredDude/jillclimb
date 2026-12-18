let log = "";
function n(mark, value) {
  log += mark;
  return {
    valueOf() {
      log += ".";
      return value;
    },
  };
}
function s(mark, value) {
  log += mark;
  return {
    toString() {
      log += ".";
      return value;
    },
  };
}
const z = Temporal.ZonedDateTime.from(
  {
    get calendar() {
      log += "C";
      return "gregory";
    },
    get year() {
      return n("Y", 2024);
    },
    get monthCode() {
      return s("B", "M01");
    },
    get day() {
      return n("D", 1);
    },
    get era() {
      return s("E", "ce");
    },
    get eraYear() {
      return n("e", 2024);
    },
    get hour() {
      return n("H", 1);
    },
    get microsecond() {
      return n("u", 0);
    },
    get millisecond() {
      return n("l", 0);
    },
    get minute() {
      return n("m", 0);
    },
    get month() {
      return n("M", 1);
    },
    get nanosecond() {
      return n("N", 0);
    },
    get second() {
      return n("S", 0);
    },
    get offset() {
      return s("O", "+00:00");
    },
    get timeZone() {
      log += "Z";
      return "UTC";
    },
  },
  {
    get overflow() {
      return s("v", "reject");
    },
    get offset() {
      return s("o", "reject");
    },
    get disambiguation() {
      return s("d", "compatible");
    },
  },
);
z.hour === 1 && log === "CD.E.e.H.u.l.m.M.B.N.O.S.ZY.d.o.v.";
