const text = "0".repeat(512) + "65";
const args = Array(32).fill(text);
let seen = 0;
const last = {
  valueOf() {
    seen++;
    return "65536";
  },
};
const radix = "0x" + "0".repeat(8192) + "41";
