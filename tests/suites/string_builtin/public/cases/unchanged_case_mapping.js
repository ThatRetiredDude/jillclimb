const text = "\uD800\u{1f331}ABC%2F";
let log = "";
const receiver = {
  toString() {
    log += "s";
    return text;
  },
};
const second = {
  toString() {
    log += "l";
    return "en";
  },
};
const upper = String.prototype.toLocaleUpperCase.call(receiver, ["lt", second]);
let caught = false;
try {
  text.toLocaleUpperCase(["lt", "en--US"]);
} catch (e) {
  caught = e instanceof RangeError;
}
upper === text && log === "sl" && caught
  && "".toLowerCase() === ""
  && "ßi\u0307".toLocaleUpperCase("lt") === "SSI"
  && "ß".toUpperCase() === "SS"
  && String.prototype.toLowerCase.call(42) === "42";
