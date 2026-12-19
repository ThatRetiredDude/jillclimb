String.fromCharCode(...args) === "A".repeat(32)
  && String.fromCodePoint(...args) === "A".repeat(32)
  && String.fromCodePoint(text, last) === "A\u{10000}"
  && String.fromCharCode(radix) === "A"
  && seen === 1;
