const z = Temporal.ZonedDateTime.from("2024-03-09T12:00[America/New_York]");
z.add("P1D").hour === 12 && z.add("PT24H").hour === 13;
