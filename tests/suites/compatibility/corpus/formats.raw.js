// Named locales have a different wire representation from the English
// default. Save both their resolved options and observable results.
const elapsed = new Intl.DurationFormat("de", {style: "digital", fractionalDigits: 2});
const relative = new Intl.RelativeTimeFormat("de", {numeric: "always"});
const clock = new Intl.DateTimeFormat("de", {
    timeZone: "UTC", second: "numeric", fractionalSecondDigits: 3
});
function sample() {
    return [elapsed.format("PT1M1.239S"), relative.format(-1, "day"), clock.format(123)];
}
const original = sample();
original[1].includes("1") && original[2].includes("123")
