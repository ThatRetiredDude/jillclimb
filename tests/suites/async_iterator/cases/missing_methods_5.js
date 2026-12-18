ok = false;
i.next = () => ({});
w.next().catch(e => {
  ok = e.name === "TypeError";
});
