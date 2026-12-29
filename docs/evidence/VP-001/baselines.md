# VP-001 baselines

Append-only. See `README.md` for the record grammar and the `kind: baseline`
mandatory-field list.

## VP-001 Linux baseline -- run 35252892166 (2026-09-17)

| field | value |
| --- | --- |
| `record_id` | VP-001-BASE-01 |
| `kind` | baseline |
| `os_build` | Ubuntu 24.04.5 LTS (noble); kernel 6.17.0-1022-azure |
| `architecture` | x86_64 |
| `webview_runtime` | libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.1 |
| `packaging_substrate` | bundle.targets: deb, rpm, appimage, msi, nsis, app, dmg (Linux retained format: AppImage) |
| `assistive_technology` | none exercised - VP-S19 out of scope |
| `test_date` | 2026-09-17 |
| `runner_image` | ubuntu-24.04, image version 20260907.300.1, image provisioner 20260828.587, runner 2.337.0 -- transcribed from this run's own "Set up job" log, not from an environment variable |
| `rust_version` | rust-version (MSRV) 1.98.1; rustc 1.98.1 (48a229cea 2026-09-01) |
| `node_version` | v22.23.2 |
| `pnpm_version` | 11.25.0 |
| `git_version` | 2.55.0 |
| `tauri_version` | 2.11.5 |
| `tauri_cli_version` | 2.11.4 (@tauri-apps/cli) |
| `tauri_action_version` | tauri-apps/tauri-action, tag action-v1.0.0 |
| `tauri_driver_version` | 2.0.6 |
| `webdriver_binary` | WebKitWebDriver, from the webkit2gtk-driver package on the runner |

## VP-001 Linux baseline -- run 51826516839 (2026-12-25)

| field | value |
| --- | --- |
| `record_id` | VP-001-BASE-02 |
| `kind` | baseline |
| `os_build` | Ubuntu 24.04.5 LTS (noble); kernel 7.0.0-1018-aws |
| `architecture` | x86_64 |
| `webview_runtime` | libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2 |
| `packaging_substrate` | bundle.targets: deb, rpm, appimage, msi, nsis, app, dmg (Linux retained format: AppImage) |
| `assistive_technology` | none exercised - VP-S19 out of scope |
| `test_date` | 2026-12-25 |
| `runner_image` | ubuntu-24.04, image version 20261129.29.1, image provisioner 20261111.635, runner 2.338.2 -- transcribed from this run's own "Set up job" log, not from an environment variable |
| `rust_version` | rust-version (MSRV) 1.98.1; rustc 1.98.1 (48a229cea 2026-09-01) |
| `node_version` | v22.23.2 |
| `pnpm_version` | 11.25.0 |
| `git_version` | 2.56.1 |
| `tauri_version` | 2.11.5 |
| `tauri_cli_version` | 2.11.4 (@tauri-apps/cli) |
| `tauri_action_version` | tauri-apps/tauri-action, tag action-v1.0.0 |
| `tauri_driver_version` | 2.0.6 |
| `webdriver_binary` | WebKitWebDriver, from the webkit2gtk-driver package on the runner |

## VP-001 Linux baseline -- run 52046909884 (2026-12-27)

VP-001-BASE-03 differs from VP-001-BASE-02 in the kernel only: 7.0.0-1020-azure
instead of 7.0.0-1018-aws. GitHub-hosted `ubuntu-24.04` runners alternate between
an aws and an azure kernel under the same image version; runs 51952583198,
51958809097, 51962715730, 52041969337, 52046909884 and 52050208237 all landed on
7.0.0-1020-azure. Every other field equals BASE-02's, as this run's own "Set up
job" and baseline-facts log lines show. VP-001-BASE-01 and VP-001-BASE-02 stand
unchanged.

| field | value |
| --- | --- |
| `record_id` | VP-001-BASE-03 |
| `kind` | baseline |
| `os_build` | Ubuntu 24.04.5 LTS (noble); kernel 7.0.0-1020-azure |
| `architecture` | x86_64 |
| `webview_runtime` | libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.24.04.2 |
| `packaging_substrate` | bundle.targets: deb, rpm, appimage, msi, nsis, app, dmg (Linux retained format: AppImage) |
| `assistive_technology` | none exercised - VP-S19 out of scope |
| `test_date` | 2026-12-27 |
| `runner_image` | ubuntu-24.04, image version 20261129.29.1, image provisioner 20261111.635, runner 2.338.2 -- transcribed from this run's own "Set up job" log, not from an environment variable |
| `rust_version` | rust-version (MSRV) 1.98.1; rustc 1.98.1 (48a229cea 2026-09-01) |
| `node_version` | v22.23.2 |
| `pnpm_version` | 11.25.0 |
| `git_version` | 2.56.1 |
| `tauri_version` | 2.11.5 |
| `tauri_cli_version` | 2.11.4 (@tauri-apps/cli) |
| `tauri_action_version` | tauri-apps/tauri-action, tag action-v1.0.0 |
| `tauri_driver_version` | 2.0.6 |
| `webdriver_binary` | WebKitWebDriver, from the webkit2gtk-driver package on the runner |

## VP-001 Linux baseline -- local operator workstation, VP-S29 run local-20261229-1 (2026-12-29)

VP-001-BASE-04 describes a local operator workstation, not a GitHub-hosted runner.
The AppImage it exercised was built by CI (nightly scheduled tauri-build run
52500383756 on main 68d117e, artifact `vp-001-linux-baseline`), so the build
environment fields name that run's `ubuntu-24.04` image and toolchain; the
operating system, kernel and WebView are the operator host's. The image version
is transcribed from that run's own "Set up job" log. VP-001-BASE-01, VP-001-BASE-02
and VP-001-BASE-03 stand unchanged.

| field | value |
| --- | --- |
| `record_id` | VP-001-BASE-04 |
| `kind` | baseline |
| `os_build` | Ubuntu 26.04.1 LTS (resolute); kernel 7.0.0-48-generic |
| `architecture` | x86_64 |
| `webview_runtime` | libwebkit2gtk-4.1-0 2.52.6-0ubuntu0.26.04.2 (GTK libgtk-3-0t64 3.24.52-0ubuntu1; Wayland GNOME session) |
| `packaging_substrate` | AppImage built by CI: tauri-build run 52500383756 (schedule), main 68d117e, artifact `vp-001-linux-baseline`, sha256 41c59d772fd349219de439136c0ba2ba5dc6a76656346c2f0c8d17aaea05e451, matching that run's own `vp-001-artifact-digest.txt` |
| `assistive_technology` | none exercised - VP-S19 out of scope |
| `test_date` | 2026-12-29 |
| `runner_image` | not a hosted runner: a local operator workstation. The AppImage was built on the build run's image, ubuntu-24.04, image version 20261129.29.1, image provisioner 20261111.635, runner 2.338.2 -- transcribed from run 52500383756's "Set up job" log |
| `rust_version` | rust-version (MSRV) 1.98.1; rustc 1.98.1 (48a229cea 2026-09-01) -- the build run's toolchain, from its log |
| `node_version` | v22.23.2 (the build run's toolchain, from its log) |
| `pnpm_version` | 11.25.0 (the build run's toolchain, from its log) |
| `git_version` | 2.56.1 (the build run's git, from its log; the operator host's git is not recorded) |
| `tauri_version` | 2.11.5 |
| `tauri_cli_version` | 2.11.4 (@tauri-apps/cli) |
| `tauri_action_version` | tauri-apps/tauri-action, tag action-v1.0.0 |
| `tauri_driver_version` | 2.0.6 |
| `webdriver_binary` | none used on the operator host (a manual operator run, no WebDriver) |
