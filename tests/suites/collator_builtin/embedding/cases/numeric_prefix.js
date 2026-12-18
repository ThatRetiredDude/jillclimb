const compare = Intl.Collator("th", { numeric: true }).compare;
compare("2๘", "28") === 0 && compare("28", "2a") > 0 && compare("2๘", "2a") > 0
  && compare("0", "๐") === 0 && compare("๐", "0๐") === 0
  && compare("0", "0๐") === 0;
