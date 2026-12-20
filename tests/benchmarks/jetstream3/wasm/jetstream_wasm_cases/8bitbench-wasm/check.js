let checked = false;
Object.defineProperty(globalThis, "updateVideo", {
  configurable: true,
  set(validateFrame) {
    Object.defineProperty(globalThis, "updateVideo", {
      value(frame) {
        validateFrame(frame);
        checked = true;
      },
    });
  },
});
b.validate();
return checked;
