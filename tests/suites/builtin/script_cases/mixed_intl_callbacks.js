const date = Intl.DateTimeFormat("en", { timeZone: "UTC", year: "numeric" });
const number = Intl.NumberFormat("en", { useGrouping: false });
const compare = Intl.Collator("en", { numeric: true }).compare;
let trace = "";
const a = {
  toString() {
    trace += "a";
    return date.format.call(number, {
      valueOf() {
        trace += "d";
        return 0;
      },
    });
  },
};
const b = {
  toString() {
    trace += "b";
    return number.format.call(date, {
      valueOf() {
        trace += "n";
        return 20;
      },
    });
  },
};
compare.call(number, a, b) > 0 && trace === "adbn";
