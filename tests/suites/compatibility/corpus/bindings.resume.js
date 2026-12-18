// Keep the pre-yield reference and the exact function and symbol identities.
pending.next(answer).done && scope.late === 0 && globalThis.late === 42
  && identity() === self && new Box()[key] === 42 && count() === 42
  && detached() === 42
  && tokens.size === 5
  && [undefined, null, false, Symbol.for("token"), Symbol.for("x")]
    .every(t => tokens.has(t));
