const mixed = new Intl.DurationFormat("en", {
  minutes: "numeric",
  minutesDisplay: "auto",
});
mixed.format({ hours: 1, seconds: 1 }) === "1 hr, 01";
