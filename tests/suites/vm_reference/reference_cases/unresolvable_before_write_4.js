"use strict";
({ x: missing } = {
  get x() {
    globalThis.missing = 4;
    return 2;
  },
});
