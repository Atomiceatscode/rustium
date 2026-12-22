# Testing

## Unit tests

```sh
cargo test --release
```

This includes the vendored suites for URLs, the HTML tokenizer and tree construction. All of them pass, and have to keep passing.

## test262

```sh
git clone --depth 1 https://github.com/tc39/test262
cargo run --release -p rustium-js -- --test262 test262 language/
```

The last arguments choose the tests whose path contains them. Set `FAILURES=fail.txt` to write the failures to a file.

## web-platform-tests

The runner starts one headless Rustium for each test page and counts its subtests. Tests need the servers of the suite.

1. Clone the suite outside this repository. It is large, so a partial clone helps:

   ```sh
   git clone --depth 1 --filter=blob:none https://github.com/web-platform-tests/wpt
   ```

2. Let its result page report to the console by adding [`tools/wpt/report.js`](../tools/wpt/report.js) to the end of the suite's `resources/testharnessreport.js`:

   ```sh
   cat tools/wpt/report.js >> ../wpt/resources/testharnessreport.js
   ```

3. Start the servers in the clone with `python wpt serve`, after adding the hosts it asks for.

4. Run directories or single files:

   ```sh
   cargo build --release
   python tools/wpt/run.py --wpt ../wpt dom/nodes html/syntax
   python tools/wpt/run.py --wpt ../wpt -v dom/events > events.txt
   python tools/wpt/reasons.py events.txt
   ```

   `reasons.py` groups failures by message, which shows what is worth fixing first.

Useful options are `-j` for the number of pages at once, `--workers` for the variants that run in workers, and `--ca` for the certificate that signs the server's `https` pages. On Windows, each page is limited to 1.5 GB of memory.

> [!NOTE]
> Run one suite at a time. Each page is a process of its own, so two suites at once can use up the memory of a machine.

## Comparing with another browser

The headless flags are those of Chromium, so the same command makes two pictures to compare:

```sh
rustium --headless --screenshot=a.png --window-size=800,600 page.html
chrome  --headless --screenshot=b.png --window-size=800,600 page.html
```
