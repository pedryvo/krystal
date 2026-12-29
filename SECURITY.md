# Security Policy

## Supported Versions

| Version | Supported |
| :--- | :--- |
| `0.1.x` / `main` | Yes |

## Security Architecture

Krystal enforces defense-in-depth across local IPC, plugins, and AI actions:

- **Local IPC (`$XDG_RUNTIME_DIR/krystal/*.sock`):** Unix domain sockets use `0o600` permissions and `SO_PEERCRED` UID verification.
- **Sandboxed Plugins (`plugin-host`):** Out-of-process `plugin.toml` plugins run with environment scrubbing and `bwrap` isolation policies.
- **AI Destructive Actions (`app-files` / `ai-hub`):** Batch or destructive filesystem operations require an explicit visual diff confirmation modal and a valid confirmation token (`-32001 CONFIRMATION_REQUIRED`).

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report security issues privately via **GitHub Security Advisories** on [`pedryvo/krystal`](https://github.com/pedryvo/krystal/security/advisories/new). Include:

- A clear description of the vulnerability and affected crate or script.
- Steps to reproduce or a minimal proof-of-concept.
- Potential impact (e.g., privilege escalation, sandbox escape, socket permission bypass).

We will acknowledge receipt promptly and coordinate a fix before public disclosure.
