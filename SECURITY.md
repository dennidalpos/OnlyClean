# Security Policy

OnlyClean deletes files as LocalSystem, so security reports are taken seriously.

## Supported versions

Only the [latest release](https://github.com/dennidalpos/OnlyClean/releases/latest) and the `main` branch are supported. Fixes are not backported to older releases.

## Reporting a vulnerability

Please do not open a public issue for security problems.

Use GitHub's private vulnerability reporting: open the **Security** tab of this repository and choose **Report a vulnerability**. Include:

- the OnlyClean version and the Windows edition and build;
- the component involved (service, tray, command line, installer, registry cleanup);
- the steps to reproduce and the impact you observed, for example a file deleted outside a cleaning folder, a link followed, or a standard user reaching another profile or a system category.

Remove real user names, machine names and paths from logs and screenshots before attaching them.

You can expect an acknowledgement within a few days. Confirmed issues are fixed on `main`, released, and disclosed once a fixed release is available.

## Scope notes

- The protections that matter most are described in [docs/security.md](docs/security.md): hard-coded protected folders, handle-based deletion that never follows links, and per-user cleaning through the service.
- The tray and the command line talk to the service over a named pipe owned by SYSTEM; the service identifies each caller and lets a standard user clean only their own profile.
- `config.toml` is ignored unless its owner is an administrator, SYSTEM or TrustedInstaller (for the command line, also the user running it).
- An administrator can configure custom rules that delete files: that is expected behavior, not a vulnerability, as long as the hard-coded protections still hold.
- The MSI and the executables are not code-signed yet; check downloads against the `.sha256` file of each release.
