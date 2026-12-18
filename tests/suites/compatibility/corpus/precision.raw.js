// Different magnitudes reverse which digit limit keeps more precision.
function rounded(roundingPriority) {
    return new Intl.NumberFormat("en", {
        roundingPriority, maximumFractionDigits: 1, maximumSignificantDigits: 3,
        roundingMode: "halfEven", useGrouping: false
    });
}
const more = rounded("morePrecision"), less = rounded("lessPrecision");
const comparisons = [0, 0.25, 1234.55].values().drop(1).take(2)
    .flatMap(x => [more.format(x), less.format(x)]);
const percent = new Intl.NumberFormat("en", {style: "percent", maximumSignificantDigits: 2});
const meters = new Intl.NumberFormat("en", {style: "unit", unit: "meter", unitDisplay: "long"});
const plurals = new Intl.PluralRules("en");
const relative = new Intl.RelativeTimeFormat("en");

// A signed, non-hour offset moves the same instant to the previous day.
const utc = new Temporal.ZonedDateTime(0n, "UTC");
const local = utc.withTimeZone("-03:30");
const clock = new Intl.DateTimeFormat("en-u-hc-h23", {
    timeZone: "-03:30", hour: "2-digit", minute: "2-digit"
});

// Keep the sliding window's first block and tail across a resize. The
// untouched window and the exhausted helper must keep their distinct states.
const data = new ArrayBuffer(5, {maxByteLength: 6});
const samples = new Uint8Array(data);
samples.set([0, 1, 2, 3, 4]);
const moving = samples.values().drop(1).take(Infinity).windows(3);
const short = [42].values().windows(2, "allow-partial");
const finished = [].values().map(x => x);
// An unstarted drop can skip forever; a non-callable next must fail lazily.
const forever = [1, 2].values().drop(Infinity);
const invalid = Iterator.prototype.take.call({next: {}}, 1);
const empty = Iterator.prototype.take.call({}, 0);
moving.next().value.join() === "1,2,3" && moving.next().value.join() === "2,3,4" &&
    finished.next().done
