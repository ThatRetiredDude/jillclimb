// Preserve wrapper slots separately from properties and inherited methods.
class Flag extends Boolean {}
class Measure extends Number {
    unit = "rad";
}
let lookups = 0;
const target = new Proxy(Flag, {
    get(owner, key, receiver) {
        if (key === "prototype") lookups++;
        return Reflect.get(owner, key, receiver);
    }
});
const off = Reflect.construct(Boolean, [0], target);
const angles = [-0, Number.MIN_VALUE, -0.5, 1.25, Number.MAX_VALUE, Infinity, NaN]
    .map(x => new Measure(x));
const marker = Symbol("unit");
const boxed = Object(marker);
const label = new String("θ🚀");
const dense = Object(1n - (1n << 32768n));

// An invalid date and a date at a month boundary take different setter paths.
class Stamp extends Date {
    advance() { return this.setUTCSeconds(this.getUTCSeconds() + 1); }
}
const invalid = new Stamp(NaN);
const leap = new Stamp(Date.UTC(2000, 1, 29, 23, 59, 59, 125));
const calendar = new Intl.DateTimeFormat("en-GB-u-ca-gregory", {
    timeZone: "UTC", year: "numeric", month: "2-digit", day: "2-digit"
});
const showDate = calendar.format;
const previous = showDate(leap);
lookups === 1 && leap.getUTCDay() === 2;
