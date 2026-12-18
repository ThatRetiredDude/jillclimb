const d = Temporal.PlainDate.from("2024-02-29");
let reads = "";
const input = {
  get years() {
    reads += "Y";
    return 1;
  },
};
const opts = {
  get overflow() {
    reads += "O";
    return {
      toString() {
        reads += "C";
        return "reject";
      },
    };
  },
};
try {
  d.add(input, opts);
  false;
} catch (e) {
  e instanceof RangeError && reads === "YOC";
}
