const t = new Temporal.PlainTime(1, 10);
const opt = {
  smallestUnit: "minutes",
  roundingIncrement: 20,
  roundingMode: "halfEven",
};
t.round(opt).toString() === "01:00:00";
