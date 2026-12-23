# Third-party credits

OnlyClean's own code is released under the [MIT License](LICENSE). The components below keep their own licenses; this list covers the direct dependencies of the workspace as of version 0.3.0 (`Cargo.lock` has the full, exact dependency tree).

## User interface

| Component | License | Notes |
|---|---|---|
| [Slint](https://slint.dev) 1.19 | GPL-3.0-only OR Slint Royalty-free License 2.0 OR Slint Software License 3.0 | OnlyClean uses Slint under the [Royalty-free License](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md), which asks for an attribution: the tray window shows the Slint badge (`AboutSlint`). |
| [tauri-winrt-notification](https://github.com/tauri-apps/winrt-notification) | MIT OR Apache-2.0 | Windows toast notifications |

## Windows integration

| Component | License | Notes |
|---|---|---|
| [windows-sys](https://github.com/microsoft/windows-rs) | MIT OR Apache-2.0 | Win32 API bindings |
| [windows-service](https://github.com/mullvad/windows-service-rs) | MIT OR Apache-2.0 | Service control and dispatcher |
| [winreg](https://github.com/gentoo90/winreg-rs) | MIT | Registry access for registry cleanup |
| [dunce](https://gitlab.com/kornelski/dunce) | CC0-1.0 OR MIT-0 OR Apache-2.0 | Path canonicalization without `\\?\` prefixes |

## General purpose

| Component | License |
|---|---|
| [anyhow](https://github.com/dtolnay/anyhow) | MIT OR Apache-2.0 |
| [clap](https://github.com/clap-rs/clap) | MIT OR Apache-2.0 |
| [globset](https://github.com/BurntSushi/ripgrep/tree/master/crates/globset) | Unlicense OR MIT |
| [serde](https://github.com/serde-rs/serde) and [serde_json](https://github.com/serde-rs/json) | MIT OR Apache-2.0 |
| [toml](https://github.com/toml-rs/toml) | MIT OR Apache-2.0 |
| [tempfile](https://github.com/Stebalien/tempfile) (tests only) | MIT OR Apache-2.0 |

## Build tools

| Tool | License | Notes |
|---|---|---|
| [WiX Toolset](https://wixtoolset.org) 5 | MS-RL | Builds the MSI; not shipped inside it. |
| [Rust](https://www.rust-lang.org) toolchain | MIT OR Apache-2.0 | |

The tray uses the Windows system fonts and the stock Windows UAC shield icon from the running system; none are bundled.
