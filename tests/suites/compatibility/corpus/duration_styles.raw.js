// Digital clocks mix numeric and two-digit units; the other styles name each unit.
const styles = ["short", "long", "narrow", "digital"];
const clocks = styles.map(style => new Intl.DurationFormat("en", {style}));
const original = clocks.map(clock => clock.format("PT1H2M3S"));
original[3] === "1:02:03"
