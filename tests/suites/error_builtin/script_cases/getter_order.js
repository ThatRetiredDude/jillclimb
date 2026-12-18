let log = "";
const reason = {};
const obj = {
  get name() {
    log += "n";
    return {
      toString() {
        log += "c";
        return "kind";
      },
    };
  },
  get message() {
    log += "m";
    throw reason;
  },
};
let caught;
try {
  Error.prototype.toString.call(obj);
} catch (e) {
  caught = e;
}
log === "ncm" && caught === reason;
