// The iterator must take its next sample from the live view, not a saved copy.
let failed = false;
try {
  invalid.next();
} catch (e) {
  failed = e instanceof TypeError;
}
data.resize(6);
samples[5] = 5;
const row = moving.next().value;
const tail = samples.subarray(3);
const moved = data.transfer();
const fixed = new Uint8Array(moved.transferToFixedLength()).subarray(3);
failed && forever.next().done && row.join() === "3,4,5" && tail.length === 0
  && fixed.join() === "3,4,5"
  && short.next().value.join() === "42" && short.next().done
  && finished.next().done
  && empty.next().done
  && comparisons.toArray().join() === "0.25,0.2,1234.6,1230"
  && percent.format(0.126) === "13%" && meters.format(2) === "2 meters"
  && plurals.resolvedOptions().pluralCategories.join() === "one,other"
  && relative.formatToParts(-2, "hour").some(p => p.unit === "hour")
  && utc.timeZoneId === "UTC" && local.timeZoneId === "-03:30"
  && local.day === 31
  && local.toInstant().equals(utc.toInstant()) && clock.format(0) === "20:30";
