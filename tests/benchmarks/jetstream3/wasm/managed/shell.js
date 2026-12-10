// The UI drivers install their own animation queues. Use promise jobs for
// remaining timers, including .NET's cache cleanup, without wall-clock delays.
const Module = {};
const modules = {};
const JetStream = {
    preload: {},
    getBinary: path => benchmarkBytes(path),
    dynamicImport: path => modules[path](),
};
const output = [];
function print(...args) { output.push(args.join(" ")); }
const console = {
    log: print, info: print, debug: print, warn: print,
    assert(ok, ...args) { if (!ok) throw new Error(args.join(" ")); },
    error(...args) { throw new Error(args.join(" ")); }
};
globalThis.console = console;
globalThis.performance = { now: () => Date.now() - 1577836800000 };
globalThis.fetch = path => { throw new Error("Unmapped fetch " + path); };
globalThis.setTimeout = (fn, delay = 0, ...args) => {
    const timer = {active: true};
    Promise.resolve().then(() => { if (timer.active) fn(...args); });
    return timer;
};
globalThis.clearTimeout = timer => { if (timer) timer.active = false; };

async function runManaged(check) {
    try {
        const benchmark = new Benchmark();
        await benchmark.init();
        await benchmark.runIteration();
        if (!check(benchmark)) throw new Error("Incomplete managed workload");
        return true;
    } catch (error) {
        throw [error, error?.stack, ...output].join("\n");
    }
}

// Both UI drivers report results through print. Check that all frames reached
// the report step without asserting anything about the simulated clock.
function dartComplete() {
    const fields = ["TimeToMain", "TimeToFirstFrame", "AverageBuild", "AverageDraw", "AverageFrame"];
    return fields.length === output.length &&
        fields.every((field, i) => output[i].startsWith("FluteTodoMVC." + field + "("));
}

function composeComplete() {
    const frames = [
        ["AnimatedVisibility", 500],
        ["LazyGrid", 5],
        ["LazyGrid-ItemLaunchedEffect", 5],
        ["LazyGrid-SmoothScroll", 25],
        ["LazyGrid-SmoothScroll-ItemLaunchedEffect", 25],
        ["VisualEffects", 5],
        ["MultipleComponents-NoVectorGraphics", 50]
    ];
    const reports = output.join("\n").split("# ").slice(1);
    return reports.length === frames.length &&
        frames.every(([name, n], i) =>
            reports[i].startsWith(name + "\n" + n + " frames (warmup 0)") &&
            reports[i].includes("TOTAL average frame time"));
}
