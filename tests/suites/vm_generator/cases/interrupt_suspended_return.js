const pending = {}, token = {}, replacement = {};
let log = "";
function* body() {
  try {
    try {
      yield token;
      log += "continued";
    } finally {
      const sent = yield pending;
      if (sent !== token) throw 1;
      log += "resumed";
    }
  } catch (e) {
    log += "caught";
    return e;
  }
}
function finish(key, value, expected) {
  const g = body(), first = g.next(), middle = g.return(pending);
  const last = g[key](value);
  return first.value === token && !first.done
    && middle.value === pending && !middle.done
    && last.value === expected && last.done && g.next().done;
}
finish("next", token, pending) && finish("return", replacement, replacement)
  && finish("throw", token, token) && log === "resumedcaught";
