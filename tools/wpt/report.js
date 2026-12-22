
// Reports results to Rustium's runner through the console.
if (window === window.top) {
    setup({ output: false });
    add_completion_callback(function (tests, status) {
        console.log('WPT:' + JSON.stringify([status.status, status.message, tests.map(function (t) {
            return [t.status, String(t.name), t.message === null ? null : String(t.message).slice(0, 300)];
        })]));
    });
}
