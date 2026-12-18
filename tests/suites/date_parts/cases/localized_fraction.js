function check(system, expected, mark) {
  const date = Intl.DateTimeFormat("en", {
    timeZone: "UTC",
    numberingSystem: system,
    hourCycle: "h23",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    fractionalSecondDigits: 3,
  });
  const parts = date.formatToParts(3723125);
  return date.format(3723125) === expected
    && parts.map(p => p.value).join("") === expected
    && parts[5].type === "literal" && parts[5].value === mark
    && parts[6].type === "fractionalSecond";
}
check("arab", "٠١:٠٢:٠٣٫١٢٥", "٫")
  && check("arabext", "۰۱:۰۲:۰۳٫۱۲۵", "٫")
  && check("mathbold", "𝟎𝟏:𝟎𝟐:𝟎𝟑.𝟏𝟐𝟓", ".");
