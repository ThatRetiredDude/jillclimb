// Preserve decimal precision and numeric wording, not just the locale.
const restored = sample();
restored.every((value, i) => value === original[i])
  && elapsed.resolvedOptions().locale === "de"
  && elapsed.resolvedOptions().fractionalDigits === 2
  && relative.resolvedOptions().locale === "de"
  && relative.resolvedOptions().numeric === "always"
  && clock.resolvedOptions().fractionalSecondDigits === 3;
