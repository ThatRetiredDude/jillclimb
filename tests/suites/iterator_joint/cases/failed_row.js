const cause = {};
let log = "";
function normal(tag) {
  return {
    next() {
      return { value: tag };
    },
    return() {
      log += tag;
      throw 1;
    },
  };
}
const broken = {
  next() {
    return {
      get value() {
        throw cause;
      },
    };
  },
  return() {
    log += "bad";
    return {};
  },
};
const h = Iterator.zipKeyed({ a: normal("a"), b: broken, c: normal("c") });
let thrown;
try {
  h.next();
} catch (e) {
  thrown = e;
}
thrown === cause && log === "ca" && h.next().done && h.return().done;
