const sections = WebAssembly.Module.customSections(m, "x");
sections.length === 2 && new Uint8Array(sections[0])[0] === 42
  && sections[1].byteLength === 0;
