// includes uses SameValueZero, while indexOf uses strict equality.
((value, needle, strict) =>
  strict ? [value].indexOf(needle) === 0 : [value].includes(needle));
