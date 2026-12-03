# This fork's web app deploys to GitHub Pages again

- **Issue:** none; found while resolving the conflicts on [#146](https://github.com/mmizutani/wordcraft/pull/146)
- **Upstream doc it would have touched:** none, as the change is this fork's own workflow
- **Not verified:** the workflow on GitHub, and the timings come from headless Chrome on one Mac

The upstream sync of 2026-12-03 made the web build's `.wasm` 124 MB, over the 100 MB file limit that GitHub Pages enforces, so the deploy stopped at the workflow's own guard. Embedded data was not the cause. The code section grew from 43 MB to 100 MB, and 45.7 MB of it before wasm-opt is `craft_ui_contract`, whose generic hooks are instantiated once per widget type.

`.github/workflows/pages.yml` now builds the web app with Cargo's `s` optimisation level and fat LTO. That gives a 69 MB `.wasm` instead of 124 MB, and 27 MiB to download instead of 40 MiB. On an 866-page document in headless Chrome, opening, page layout, PDF export and typing stayed within about 12% of the release profile and start-up was 28% faster. Level `z` would give 60 MB, but it made typing 74% slower and the other three 25-35% slower, so it was not chosen. The release profile in `Cargo.toml` and `packaging/web/package.sh` are unchanged, so release zips and desktop builds keep level 3 with thin LTO.
