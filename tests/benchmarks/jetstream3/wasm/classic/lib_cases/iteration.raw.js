
;(async () => {
    const bench = new Benchmark();
    await bench.init();
    await bench.runIteration(0);
    if (bench.validate) bench.validate(1);
    return true;
})().catch(e => { throw String(e); })
