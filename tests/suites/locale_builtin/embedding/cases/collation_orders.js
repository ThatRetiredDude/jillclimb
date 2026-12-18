const english = new Intl.Locale("en-US-u-kn");
Object.defineProperty(english, "collation", {
  get() {
    throw 1;
  },
});
const first = english.getCollations();
first[0] = "changed";
const orders = english.getCollations();
const fallback = new Intl.Locale("zzzzz").getCollations();
const explicit = new Intl.Locale("en-u-co-eor", { collation: "PHONEBK" })
  .getCollations();
let usable = true;
for (let i = 0; i < orders.length; i++) {
  const c = Intl.Collator("en", { collation: orders[i] });
  if (c.resolvedOptions().collation !== orders[i]) usable = false;
}
usable && orders.length === 2 && orders[0] === "emoji" && orders[1] === "eor"
  && fallback.length === 2 && fallback[0] === "emoji" && fallback[1] === "eor"
  && explicit.length === 1 && explicit[0] === "phonebk";
