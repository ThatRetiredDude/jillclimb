helper === alias && current === saved
  && alias.next().value === 4 && helper.next().value === 5
  && current !== saved && trace === "3"
  && helper.return().done && alias.next().done && trace === "35O";
