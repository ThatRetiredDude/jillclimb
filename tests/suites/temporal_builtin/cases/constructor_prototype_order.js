let log = "";
const year = {
  get valueOf() {
    log += "v";
    return () => {
      log += "o";
      return this;
    };
  },
  get toString() {
    log += "s";
    return () => {
      log += "t";
      return "2000.9";
    };
  },
};
const day = {
  valueOf() {
    log += "d";
    return 29;
  },
};
const target = new Proxy(function() {}, {
  get(t, key) {
    if (key !== "prototype") throw key;
    log += "p";
    return null;
  },
});
function date(y, m, c) {
  return Reflect.construct(Temporal.PlainDate, [y, m, day, c], target);
}
const leap = date(year, 2);
const valid = log === "vostdp" && leap.year === 2000 && leap.day === 29
  && Object.getPrototypeOf(leap) === Temporal.PlainDate.prototype;
log = "";
let badYear, badMonth, badCalendar, called;
try {
  date(4294967296, 2);
} catch (e) {
  badYear = e instanceof RangeError;
}
try {
  date(2000, -1);
} catch (e) {
  badMonth = e instanceof RangeError;
}
try {
  date(2000, -1, null);
} catch (e) {
  badCalendar = e instanceof TypeError;
}
try {
  Temporal.PlainDate(year, 2, day);
} catch (e) {
  called = e instanceof TypeError;
}
valid && badYear && badMonth && badCalendar && called && log === "ddd";
