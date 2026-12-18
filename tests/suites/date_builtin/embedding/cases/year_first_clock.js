const input = "1969-12-31 18:30:0.05-0530";
Date.parse(input) === 50 && new Date(input).getTime() === 50
  && Date.parse("1970-01-01T00:00:00.05Z") === 50
  && Number.isNaN(Date.parse("1970-1-1T0:0"));
