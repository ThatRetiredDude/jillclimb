log = "";
Temporal.PlainDate.compare(
  {
    get day() {
      return n("L", 1);
    },
    month: 2,
    year: 2024,
  },
  {
    day: 1,
    month: 2,
    get year() {
      return n("R", 2024);
    },
  },
) === 0 && log === "L.R.";
