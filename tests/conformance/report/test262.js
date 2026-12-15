// Run harness files as separate scripts: a strict test must not change their mode.
// Report what happened, not a grade inferred from the shell's exit code.
(function (test) {
    const shell = typeof newGlobal === "function";
    const vm = shell ? null : require("node:vm");
    const report = print;
    const rejections = new Map();
    let phase = "harness", failure, limitation, completed = false, done = 0;
    const describe = e => String(e).replace(/[\n\r]+/g, " ").slice(0, 280);
    const remember = e => { failure ??= phase + ": " + describe(e); };
    function finish() {
        const pending = rejections.size;
        if (limitation) {
            report("parsed; adapter limitation: " + limitation);
        } else if (pending) {
            let reason = rejections.values().next().value;
            // The shell otherwise exits nonzero after printing our observation.
            if (shell) {
                for (const promise of [...rejections.keys()]) {
                    promise.catch(e => { reason ??= e; });
                }
                drainJobQueue();
            }
            report(pending + " unhandled rejection(s): " + describe(reason));
        } else if (failure) {
            report(failure);
        } else if (!completed || (test.async && done !== 1)) {
            report("incomplete (async completions: " + done + ")");
        } else {
            report("completed without throwing");
        }
    }
    if (shell) {
        setPromiseRejectionTrackerCallback((p, state) => state === 0 ? rejections.set(p, null) : rejections.delete(p));
    } else {
        process.on("unhandledRejection", (e, p) => rejections.set(p, e));
        process.on("rejectionHandled", p => rejections.delete(p));
        process.once("beforeExit", finish);
    }

    function realm() {
        const global = shell ? newGlobal() : vm.runInNewContext("globalThis");
        return {global, evalScript: s => global.eval(s), createRealm: realm};
    }
    globalThis.$262 = {global: globalThis, createRealm: realm, evalScript: s => (0, eval)(s)};
    async function run() {
        for (const src of test.harness) {
            if (shell) evaluate(src);
            else vm.runInThisContext(src);
        }
        if (test.async) {
            globalThis.__consolePrintHandle__ = message => {
                done++;
                if (message !== "Test262:AsyncTestComplete") remember(message);
            };
        }
        const source = (test.mode === "strict" ? '"use strict";\n' : "") + test.source;
        const modules = new Map();
        function link(name, referrer, extra) {
            const type = extra?.attributes?.type ?? extra?.type;
            if (type || (!modules.has(name) && !Object.hasOwn(test.fixtures, name))) {
                limitation = type ? "no loader for type " + type : "no loader for " + name;
                throw Error(limitation);
            }
            if (!modules.has(name)) modules.set(name, new vm.SourceTextModule(test.fixtures[name], options));
            return modules.get(name);
        }
        const options = {
            async importModuleDynamically(name, referrer, attributes) {
                const mod = link(name, referrer, attributes);
                if (mod.status === "unlinked") await mod.link(link);
                await mod.evaluate();
                return mod.namespace;
            }
        };
        phase = "parse";
        if (test.mode === "module") {
            if (shell) {
                parseModule(source);
                // Only the file loader can resolve relative specifiers here.
                // Unrelated sibling fixtures can contain deliberate syntax errors.
                phase = "link/evaluation";
                await import(test.path);
            } else {
                const mod = new vm.SourceTextModule(source, options);
                modules.set("./" + test.name, mod);
                phase = "link";
                await mod.link(link);
                phase = "evaluation";
                await mod.evaluate();
            }
        } else {
            const script = shell ? parse(source) : new vm.Script(source, options);
            phase = "evaluation";
            if (shell) evaluate(source);
            else script.runInThisContext();
        }
        completed = true;
    }
    run().catch(remember);
    if (shell) {
        drainJobQueue();
        finish();
        quit(0);
    }
})
