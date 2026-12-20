# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Versions follow [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Fixed

- Mini App: on a phone the screen view opens full screen, so turning the phone on its side turns the
  picture with it instead of cutting it; on its side the keys row and the zoom share one row.

## [1.0.0] - 2026-12-20

First stable release. Earlier 0.x versions were development builds and are no longer published.

### Added

- Agent for Windows, Linux and macOS, paired with a Telegram bot: status, uptime, network, public IP,
  restart, shut down, key rotation and revocation.
- Remote desktop from the Telegram Mini App and DeviceMesh Viewer: view and control, H.264 video
  with JPEG fallback, zoom, monitor choice and an on-device notice and consent setting.
- Signed self-update of the bot and the agents, with rollback.

[Unreleased]: https://github.com/tabrizgulmammadov/devicemesh/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/tabrizgulmammadov/devicemesh/releases/tag/v1.0.0
