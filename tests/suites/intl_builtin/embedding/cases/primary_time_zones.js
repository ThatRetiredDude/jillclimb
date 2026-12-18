const zones = Intl.supportedValuesOf("timeZone");
let valid = true;
let found = 0;
for (let i = 0; i < zones.length; ++i) {
  const zone = zones[i];
  if (i > 0 && zones[i - 1] >= zone) valid = false;
  if (
    zone === "UTC" || zone === "America/New_York"
    || zone === "Atlantic/Reykjavik"
  ) found += 1;
  if (zone === "US/Eastern" || zone === "Etc/GMT") valid = false;
}
valid && found === 3 && zones.length === 446;
