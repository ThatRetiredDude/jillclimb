const names = new Intl.DisplayNames("en", { type: "region" });
const compare = new Intl.Collator("en").compare;
let calls = 0;
function name(n) {
  return names.of({
    toString() {
      calls += 1;
      if (
        n > 0 && compare({
          toString() {
            return name(n - 1);
          },
        }, "Canada")
      )
        throw 1;
      return "CA";
    },
  });
}
try {
  name(40) === "Canada" && calls === 41;
} catch (e) {
  false;
}
