const reason = {},
  key = {
    toString() {
      log += "k";
      throw 1;
    },
  };
let log = "";
async function set(value) {
  try {
    null[key] = await value;
  } catch (e) {
    log += e === reason ? "r" : e instanceof TypeError ? "n" : "?";
  }
}
set(1);
set(Promise.reject(reason));
log === "";
