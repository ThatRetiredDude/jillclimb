let order = "";
let base = {
  valueOf() {
    order += "b";
    return -4294967296n;
  },
};
let exponent = {
  valueOf() {
    order += "e";
    return 513n;
  },
};
let power = base ** exponent;
order === "be" && power;
