function check(resolve, name) {
  let reads = 0;
  if (
    resolve({
      toString() {
        reads++;
        return name;
      },
    }) !== name || reads !== 1
  )
    return false;
  const invalid = [
    name.toUpperCase(),
    name.slice(1),
    name + "\0",
    name + "\ud800",
  ];
  for (const value of invalid) {
    try {
      resolve(value);
      return false;
    } catch (error) {
      if (!(error instanceof RangeError)) return false;
    }
  }
  const sentinel = {};
  try {
    resolve({
      toString() {
        throw sentinel;
      },
    });
    return false;
  } catch (error) {
    return error === sentinel;
  }
}
check(
  x => Intl.Collator("en", { caseFirst: x }).resolvedOptions().caseFirst,
  "upper",
)
  && check(
    x => Intl.DateTimeFormat("en", { month: x }).resolvedOptions().month,
    "long",
  )
  && check(x =>
    new Intl.DisplayNames("en", { type: "language", style: x })
      .resolvedOptions().style, "narrow")
  && check(x =>
    new Intl.DisplayNames("en", { type: x })
      .resolvedOptions().type, "dateTimeField")
  && check(x =>
    Intl.NumberFormat("en", { notation: x })
      .resolvedOptions().notation, "scientific")
  && Intl.Collator("en", { collation: "EoR" }).resolvedOptions().collation
    === "eor";
