# Security Policy

## Supported Versions

Clearway is currently in pre-release (`0.1.x`). Security fixes are applied to the `main` branch and included in the next release.

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub Issues.**

Instead, report them privately via GitHub Security Advisories:

- <https://github.com/zennnnnnn11/clearway/security/advisories/new>

Please include:

- A clear description of the issue and affected component (desktop UI, CLI, service, IPC, installer/provisioner, or WinINet/proxy handling)
- Steps to reproduce or a minimal proof of concept
- Windows version/build and Clearway version

**Never include real subscription URLs, node credentials, or private tokens in reports.**

## Security Architecture Summary

Clearway is designed around strict privilege separation on Windows 11:

- **Privilege boundary**: The desktop app and CLI run in the enrolled user session; only `mihomo-service` runs as `LocalSystem` under SCM.
- **IPC authentication**: Local named pipe (`IPC v2`) enforces enrolled owner SID, active interactive session (physical desktop or RDP/Hyper-V Enhanced Session, rejecting Session 0 unless explicitly provisioned), Medium+ integrity, non-AppContainer, and matching client process primary token.
- **Integrity pinning**: Bundled `mihomo.exe`, `Country.mmdb`, and desktop `.mrs` rule seeds are verified against pinned SHA-256 digests (`installer/artifacts.lock.json`).
- **Memory safety**: 11 of 12 workspace crates enforce `#![forbid(unsafe_code)]`; all Win32 FFI is isolated in `crates/platform` behind safe RAII wrappers.
- **System proxy safety**: WinINet changes are journaled before takeover and restored automatically on stop, exit, or service loss.

For full trust-boundary details, see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).
