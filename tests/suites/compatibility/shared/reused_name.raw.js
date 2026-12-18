// Both writes to total can use the same name constant and reference pair.
let total = 40;
const counter = (function* () {
    total += 1;
    return total += yield total;
})();
counter.next().value === 41
