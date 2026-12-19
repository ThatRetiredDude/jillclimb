let release;
const gate = new Promise(r => release = r);
ui.render(ui.button("go", () => release("<b>done</b>")));
void gate.then(text => ui.render(text));
