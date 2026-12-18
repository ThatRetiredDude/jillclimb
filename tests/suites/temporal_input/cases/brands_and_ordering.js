const dt = new Temporal.PlainDateTime(1999, 1, 2, 3);
Object.defineProperty(dt, "day", {
  get() {
    throw 1;
  },
});
const d = Temporal.PlainDate.from(dt);
d.day === 2 && Temporal.PlainTime.from(dt).hour === 3;
