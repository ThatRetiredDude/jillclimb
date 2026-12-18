// The host moves the call to inner before outer creates its arguments object.
let innerArgs, readInner, writeOuter;
function inner(x) {
    innerArgs = arguments;
    readInner = () => x;
}
function outer(x) {
    inner(41);
    writeOuter = value => x = value;
    return arguments;
}
const outerArgs = outer(42);
innerArgs[0] === 41 && outerArgs[0] === 42
