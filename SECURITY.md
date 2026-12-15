# Security policy

## Report a vulnerability

Send the report to `devicemesh.app@gmail.com`. Do not open a public issue.

Include:

- The affected component: `devicemesh-agent`, `devicemesh-bot`, the protocol, an install script or the Mini App.
- The version or commit.
- The steps to reproduce, and what an attacker gains.

You get an answer within 7 days. A fix and a release note follow, and you get credit if you want it.

## Supported versions

DeviceMesh has no stable release yet. Only the latest commit on `main` gets fixes.

## Design

- Security model: [docs/SECURITY.md](docs/SECURITY.md)
- Threat model: [docs/THREAT_MODEL.md](docs/THREAT_MODEL.md)
- Remote desktop on Wayland ([ADR 0028](docs/adr/0028-remote-desktop-wayland.md); in the Linux packages, not yet tested by hand on GNOME or KDE): what the person at the device approves, and [how to revoke a grant](docs/SECURITY.md#revoke-a-wayland-grant)
- Release integrity: [ADR 0010](docs/adr/0010-supply-chain-and-release-integrity.md) and [ADR 0017](docs/adr/0017-agent-release-packages-per-os.md)
