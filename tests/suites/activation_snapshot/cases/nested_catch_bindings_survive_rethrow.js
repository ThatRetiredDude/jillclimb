const first = {}, second = {};
function* nested() {
  try {
    try {
      yield first;
    } catch (reason) {
      yield () => reason;
      throw reason;
    } finally {
      yield "cleanup";
    }
  } catch (reason) {
    yield next => {
      const old = reason;
      reason = next;
      return old;
    };
    return reason;
  }
}
const g = nested();
const start = g.next();
!start.done && start.value === first;
