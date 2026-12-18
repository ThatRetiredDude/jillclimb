
(function (send, streaming) {
    return function print() {
        var line = "";
        for (var i = 0; i < arguments.length; i++) {
            var value = arguments[i];
            var text = typeof value === "string" ? value : `${value}`;
            if (i !== 0) text = " " + text;
            if (streaming) send(text, false);
            else line = i === 0 ? text : line + text;
        }
        send(line, true);
    };
})