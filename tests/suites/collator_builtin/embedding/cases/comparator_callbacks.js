const cmp = Intl.Collator("en", { numeric: true }).compare;
const sorted = ["10", "𝟐", "02", "1"].sort(cmp);
const sentinel = {};
let seen = false;
let caught;
const left = {
  toString() {
    throw sentinel;
  },
};
const right = {
  toString() {
    seen = true;
    return "x";
  },
};
try {
  cmp(left, right);
} catch (error) {
  caught = error;
}
!seen && caught === sentinel && sorted[0] === "1"
  && sorted[1] === "𝟐" && sorted[2] === "02" && sorted[3] === "10";
