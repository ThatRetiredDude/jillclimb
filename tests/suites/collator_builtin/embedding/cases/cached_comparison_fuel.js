const cmp = Intl.Collator("en-u-kn").compare;
const left = "é𝟐".repeat(512);
const right = "e\u030102".repeat(512);
let done = false;
try {
  done = cmp(left, right) === 0;
} catch (error) {
  done = false;
}
done;
