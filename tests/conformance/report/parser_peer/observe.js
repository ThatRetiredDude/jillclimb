(function (sources, shell, target) {
    const isModule = target === "module";
    let compile;
    if (shell) {
        compile = isModule ? parseModule : parse;
    } else {
        const vm = require("node:vm");
        const Parser = isModule ? vm.SourceTextModule : vm.Script;
        compile = source => new Parser(source);
    }
    function check(source) {
        try {
            compile(source);
            return "accepted";
        } catch (error) {
            if (!(error instanceof SyntaxError)) throw error;
            return "SyntaxError";
        }
    }
    // A Function constructor would incorrectly allow top-level return.
    if (check("return;") !== "SyntaxError" || check("throw 0;") !== "accepted" ||
        check("export {};") !== (isModule ? "accepted" : "SyntaxError"))
        throw new Error("Expected a parse-only " + target + " compiler");
    const results = sources.map(check);
    if (results.length === 1) {
        print(results[0]);
    } else if (results.includes("SyntaxError")) {
        print("original: " + results[0] + "; explicit: " + results[1]);
    } else if (shell) {
        // SpiderMonkey exposes its own syntax trees. Source locations alone
        // would distinguish even a redundant pair of parentheses.
        const [a, b] = sources.map(s => JSON.stringify(Reflect.parse(s, { target, loc: false })));
        print(a === b ? "both accepted; same serialized trees" : "both accepted; trees differ");
    } else {
        print("both accepted; trees not compared");
    }
})
