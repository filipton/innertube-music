// The player defines the URL builder beside the entire browser UI. Evaluate a
// declaration only when the builder reads it and keep just those declarations.
(program) => {
    const [namespace, entry, definitions, primer] = JSON.parse(program);
    // Browser engines render a recursive array element as an empty string.
    const joining = new Set();
    const join = Array.prototype.join;
    Array.prototype.join = function(separator) {
        if (joining.has(this)) return "";
        joining.add(this);
        try {
            return join.call(this, separator);
        } finally {
            joining.delete(this);
        }
    };
    const scope = Object.create(null);
    const members = Object.create(null);
    scope.window = globalThis;
    scope[namespace] = members;
    const used = Object.create(null);
    const compile = source => Function("scope", "with(scope){return (" + source + ")}")(scope);
    for (const [name, definition] of Object.entries(definitions)) {
        const [base, member] = name.split(".");
        const owner = member ? members : scope;
        const key = member || base;
        const save = value => Object.defineProperty(owner, key, {
            value, writable: true, configurable: true
        });
        Object.defineProperty(owner, key, {
            configurable: true,
            set: save,
            get() {
                save(undefined);
                used[name] = definition;
                const [source, methods] = definition;
                const value = compile(source);
                save(value);
                for (const [method, body] of methods) value.prototype[method] = compile(body);
                return value;
            }
        });
    }
    const make = entry.includes(".") ? members[entry.slice(namespace.length + 1)] : scope[entry];
    // Some builds read their own names with a value left in a shared slot by the caller.
    const prime = primer ? compile(primer) : () => {};
    // The audio formats in a player response often share the same n value.
    let previous, token;
    return {
        transform(s, n) {
            const fresh = n && n !== previous;
            const query = fresh ? "?n=" + encodeURIComponent(n) : "";
            prime();
            const parsed = make("https://rr1---sn-test.googlevideo.com/videoplayback" + query, "sig", encodeURIComponent(s));
            if (fresh) {
                token = parsed.get("n");
                previous = n;
            }
            return [s ? decodeURIComponent(parsed.get("sig") ?? "") : "", n ? token : ""];
        },
        prepared() {
            return JSON.stringify([namespace, entry, used, primer]);
        }
    };
}
