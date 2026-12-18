let types = 0, raw = 0;
function typed(e) {
  if (e instanceof TypeError) types++;
}
import("dep", null).catch(typed);
import("dep", 0).catch(typed);
import("dep", { with: "json" }).catch(typed);
import("dep", { with: { invalid: "value" } }).catch(typed);
import(Symbol()).catch(typed);
import({
  toString() {
    throw 42;
  },
}).catch(e => raw += e);
import("dep", {
  get with() {
    throw 17;
  },
}).catch(e => raw += e);
