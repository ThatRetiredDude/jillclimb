let renders = 0;
ui.render(() => {
  const [n, set] = React.useState(40);
  const [step, change] = React.useState(2);
  renders++;
  return ui.row(
    ui.title(n),
    ui.button("step", () => set(n + step)),
    ui.button("double", () => change(s => s * 2)),
  );
});
ui.click(1);
