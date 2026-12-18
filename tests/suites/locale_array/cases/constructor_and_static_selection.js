let count = 0;
for (const C of [Intl.DateTimeFormat, Intl.NumberFormat, Intl.Segmenter]) {
  let trace = "", last = "de-u-nu-arab";
  const tags = {
    length: 3,
    0: "qaa",
    get 1() {
      trace += "g";
      return {
        toString() {
          trace += "t";
          return "DEU-u-nu-arab";
        },
      };
    },
    get 2() {
      trace += "r";
      return last;
    },
  };
  const options = {
    get localeMatcher() {
      trace += "m";
      return "lookup";
    },
  };
  const resolved = new C(tags, options).resolvedOptions();
  const subset = C.supportedLocalesOf(tags, options);
  const name = C === Intl.Segmenter ? "de" : last;
  if (resolved.locale === name && subset.length === 1 && subset[0] === last)
    count++;
  last = "invalid_tag";
  try {
    new C(tags, options);
  } catch (e) {
    if (e instanceof RangeError) count++;
  }
  try {
    C.supportedLocalesOf(tags, options);
  } catch (e) {
    if (e instanceof RangeError) count++;
  }
  if (trace === "gtrmgtrmgtrgtr") count++;
}
count === 12;
