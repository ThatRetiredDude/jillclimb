// Check the formatter style separately from its resolved per-unit styles.
clocks.every((clock, i) => {
  const { style, hours, minutes } = clock.resolvedOptions();
  return style === styles[i]
    && hours === (style === "digital" ? "numeric" : style)
    && minutes === (style === "digital" ? "2-digit" : style)
    && clock.format("PT1H2M3S") === original[i];
});
