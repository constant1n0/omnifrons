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
