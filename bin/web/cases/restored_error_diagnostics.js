let touched = false;
class Custom extends Error {
  get name() {
    touched = true;
  }
}
const custom = new Custom("detail");
const aggregate = new AggregateError([], "many");
const suppressed = new SuppressedError(1, 2, "both");
const guarded = new Custom();
Object.defineProperty(guarded, "message", {
  get() {
    touched = true;
  },
});
const detached = Object.setPrototypeOf(new Error("alone"), null);
const fake = Object.create(Error.prototype);
