// This host supports only the form element needed for property tests.
class HTMLFormElement {
    get tagName() { return "FORM"; }
    get [Symbol.toStringTag]() { return "HTMLFormElement"; }
}
const document = {
    createElement(tag) {
        if (String(tag).toLowerCase() !== "form") throw new TypeError();
        return new HTMLFormElement();
    }
};
