// Reuse the original constructor target, prototypes and built-in payloads.
(function() {
  const on = Reflect.construct(Boolean, [off], target);
  if (
    lookups !== 2 || !(off instanceof Flag)
    || Object.getPrototypeOf(on) !== Flag.prototype
    || off.valueOf() || !Boolean(off) || on.toString() !== "true"
  ) return "Boolean data";
  if (
    boxed.valueOf() !== marker || boxed.description !== "unit"
    || label.length !== 3 || [...label].join() !== "θ,🚀"
    || Reflect.deleteProperty(label, 1)
  )
    return "boxed keys";
  const [zero, tiny, half, angle, huge, infinity, nan] = angles;
  if (
    !(zero instanceof Measure) || angle.unit !== "rad"
    || !Object.is(Math.sign(zero), -0)
    || !Object.is(Math.round(half), -0) || Math.log2(tiny) !== -1074
    || Math.hypot(nan, infinity) !== Infinity
    || !Number.isNaN(Math.sin(infinity))
  )
    return "number boundaries";
  for (const x of [tiny, half, angle, huge]) {
    const norm = Math.hypot(Math.cos(x), Math.sin(x));
    if (!(Math.abs(norm - 1) < 1e-14)) return "angle reduction";
  }
  if (
    Math.log1p(Math.expm1(angle)).toFixed(6) !== "1.250000"
    || !(Math.atan2(zero, half) < -3)
    || Math.cbrt(Math.pow(half, 3)).toFixed(6) !== "-0.500000"
  )
    return "numeric coercion";
  // Check every limb, including the carry across the middle of the square.
  if (
    dense.valueOf() >= 0n
    || dense ** 2n !== (1n << 65536n) - (1n << 32769n) + 1n
  )
    return "dense BigInt";

  if (
    calendar.format !== showDate || showDate(leap) !== previous
    || leap.advance() !== Date.parse("2000-03-01T00:00:00.125Z")
    || showDate(leap) === previous
  ) return "date rollover";
  if (
    invalid.toJSON() !== null || !Number.isNaN(invalid.setUTCDate(1))
    || invalid.setUTCFullYear(2000, 1, 29) !== Date.UTC(2000, 1, 29)
  ) return "invalid date";
  return true;
})();
