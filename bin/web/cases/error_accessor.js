let touched = false;
const e = new Error();
Object.defineProperty(e, "message", {
  get() {
    touched = true;
  },
});
throw e;
