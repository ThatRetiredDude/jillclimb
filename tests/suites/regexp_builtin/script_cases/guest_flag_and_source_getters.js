const re = new RegExp("a", "g");
let order = "";
Object.defineProperty(re, "global", {
  get: function() {
    order += "g";
    return false;
  },
});
Object.defineProperty(re, "unicodeSets", {
  get: function() {
    order += "v";
    return true;
  },
});
Object.defineProperty(re, "source", {
  get: function() {
    order += "s";
    return 13;
  },
});
const flags = re.flags;
const text = re.toString();
flags === "v" && text === "/13/v" && order === "gvsgv";
