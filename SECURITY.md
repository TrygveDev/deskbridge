# Security

Deskbridge lets other computers see and control yours, so security issues matter a lot.

## How it's protected

- The sharing service listens only on the computer's Tailscale address. Only devices on your tailnet, or ones you've shared with, can reach it, and Tailscale encrypts and authenticates all traffic.
- Every connection must be allowed by the person at the computer (or come from a device they chose to trust). Who is asking comes from Tailscale's `whois`, not from anything the other side claims.
- While someone is viewing, a banner shows who it is and lets you disconnect them.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#security-model) for details.

## Reporting a vulnerability

Please **don't** open a public issue. Use GitHub's private vulnerability reporting instead: the repository's **Security** tab, then **Report a vulnerability**. You'll get an answer within a few days.

Only the latest release is supported with fixes.
