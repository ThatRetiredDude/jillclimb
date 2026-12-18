let reason = {}, seen;
function f() {
  return import("dep", {
    get with() {
      throw reason;
    },
  });
}
let pending = f().catch(e => {
  seen = e;
});
