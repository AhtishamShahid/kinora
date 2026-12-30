# UI suite

Runs the same scenarios in a browser against upstream's UI and ours, and compares what is seen, asked of the server, and saved.

    npm ci
    export TEMPLATES_DIR=/path/to/upstream/templates   # or --upstream-dir: the server needs upstream's templates and static files
    node run.js                                  # our UI (ui/dist, target/debug) against the recordings
    node run.js editor-text chat                 # only these files of tests/
    node run.js -- -g "follow mode"              # Playwright's own options after --
    node run.js --target upstream --record --upstream-dir DIR   # record again, DIR: upstream with a Next build
    node run.js --record-own                     # ours: pictures that declared differences change
    node run.js --help

- Every file in `tests/` is a shard: its own servers, ports and data. The language model is the parity suite's mock.
- Recording upstream again takes the commit before our API and settings were renamed, whose server its UI
  understands. Then run `python3 tools/goldens/rename.py` here on the new recordings.
- `recordings/*.json` hold, per step, the requests, the change of the saved deck and recorded values of upstream. `recordings/shots/` are the pictures, 480 pixels wide, as WebP. `recordings/shots-ours/` are used where a declared difference changes the picture.
- `deviations.js` declares every deliberate difference. `coverage.md` lists the inventory ids without a test, `findings.md` what the suite taught us.
- Tests find things by role, name, visible text or position on the slide. The page's clock is a fake one, so waits of the app cost no time.
- The pictures need the fonts that `.github/actions/setup` installs, and the files of `fonts/` in `/etc/fonts/conf.d`.
- Pictures are compared only in Chromium. `--browser webkit` checks everything else.
