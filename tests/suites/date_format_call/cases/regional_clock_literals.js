const time = Date.UTC(2025, 0, 5, 3, 4);
function matches(locale, options, types, text) {
  options.timeZone = "UTC";
  options.hourCycle = "h23";
  const f = Intl.DateTimeFormat(locale, options);
  const p = f.formatToParts(time);
  return p.map(x => x.type).join() === types
    && p.map(x => x.value).join("") === text && f.format(time) === text;
}
const hour = { hour: "numeric" };
const style = {
  dateStyle: "long",
  timeStyle: "short",
  numberingSystem: "latn",
};
const fields = "day,literal,month,literal,year,literal,hour,literal,minute";
matches("de", hour, "hour,literal", "03 Uhr")
  && matches("fr", hour, "hour,literal", "03 h")
  && matches("ja", hour, "hour,literal", "3時")
  && matches("zh", hour, "hour,literal", "3时")
  && matches("ar-EG", hour, "hour", "٠٣")
  && matches("de-AT", style, fields, "5. Jänner 2025 um 03:04")
  && matches("fr", style, fields, "5 janvier 2025 à 03:04")
  && matches("ar", style, fields, "5 يناير 2025 في 03:04");
