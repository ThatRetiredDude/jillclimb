const tag = "en-u-nu-thai";
for (const F of [
  Intl.NumberFormat,
  Intl.RelativeTimeFormat,
  Intl.DurationFormat,
  Intl.DateTimeFormat,
]) {
  const make = value =>
    new F(tag, { numberingSystem: value }).resolvedOptions();
  const same = make("ThAI");
  const unavailable = make("unknown-type");
  const changed = make("aRaB");
  if (
    same.locale !== tag || same.numberingSystem !== "thai"
    || unavailable.locale !== tag || unavailable.numberingSystem !== "thai"
    || changed.locale !== "en" || changed.numberingSystem !== "arab"
  ) throw F;
  let hint;
  try {
    new F(tag, {
      numberingSystem: {
        [Symbol.toPrimitive](kind) {
          hint = kind;
          return "thai-x";
        },
      },
      get style() {
        throw 1;
      },
      get hour12() {
        throw 2;
      },
    });
    throw 3;
  } catch (e) {
    if (!(e instanceof RangeError) || hint !== "string") throw e;
  }
}
true;
