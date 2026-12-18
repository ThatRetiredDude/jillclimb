const z = new Temporal.ZonedDateTime(1710054000000000000n, "US/eastern");
z.hour === 3 && z.hoursInDay === 23 && z.timeZoneId === "US/Eastern";
