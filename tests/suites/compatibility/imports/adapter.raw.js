globalThis.request = async function (gate) {
    await gate;
    (0, eval)("import('missing').catch(e => { if (e instanceof SyntaxError) caught++; });");
};
