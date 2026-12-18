input.toLocaleLowerCase(locales) === expected && calls === 1
  && expected.toLocaleUpperCase("tr").charAt(0) === "İ";
