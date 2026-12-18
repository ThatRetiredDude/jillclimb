const digital = new Intl.DurationFormat("en", { style: "digital" });
digital.format("-PT0.125S") === "-0:00:00.125";
