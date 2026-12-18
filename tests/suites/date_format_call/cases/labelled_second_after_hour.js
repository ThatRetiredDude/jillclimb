const time = Date.UTC(2025, 0, 5, 3, 4, 5, 98);
function check(locale, text, digits) {
  const f = Intl.DateTimeFormat(locale, {
    timeZone: "UTC",
    hourCycle: "h23",
    hour: "numeric",
    second: "numeric",
    fractionalSecondDigits: digits,
  });
  const p = f.formatToParts(time);
  const types = digits === undefined
    ? "hour,literal,second,literal"
    : "hour,literal,second,literal,fractionalSecond,literal";
  return f.resolvedOptions().fractionalSecondDigits === digits
    && p.map(x => x.type).join() === types
    && p.map(x => x.value).join("") === text && f.format(time) === text;
}
check("de", "03 Uhr (Sekunde: 5)")
  && check("fr", "03 h (seconde: 5)")
  && check("ja", "3時 (秒: 5)") && check("zh", "3时 (秒: 5)")
  && check("ar-EG", "٠٣ (الثواني: ٥)")
  && check("fr", "03 h (seconde: 5,0)", 1)
  && check("de-AT", "03 Uhr (Sekunde: 5,09)", 2)
  && check("ar-EG", "٠٣ (الثواني: ٥٫٠٩٨)", 3);
