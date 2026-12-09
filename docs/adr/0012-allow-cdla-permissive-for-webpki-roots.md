# 0012. Allow CDLA-Permissive-2.0 for webpki-roots only

- Status: Accepted (owner, 2026-12-09)
- Date: 2026-12-08

## Context

ADR 0003 chose iroh. ADR 0010 allows only the licenses in `deny.toml`. Any other license fails the build until an ADR accepts it.

iroh 1.6.0 depends on `iroh-relay` 1.6.0, and `iroh-relay` depends on `webpki-roots` 1.0.x. Both links are not optional:

- `iroh-1.6.0/Cargo.toml`: `[dependencies.iroh-relay]` has no `optional = true`.
- `iroh-relay-1.6.0/Cargo.toml`: `[dependencies.webpki-roots]` has no `optional = true`.

`webpki-roots` 1.0.12 has the license `CDLA-Permissive-2.0` (its `Cargo.toml`, line 26). It holds Mozilla's CA root certificates as data. The relay is off (ADR 0003), but the crate is still compiled into both binaries.

`cargo deny check` now fails on `licenses` with this one crate. Advisories, bans and sources pass.

## Decision

1. Allow `CDLA-Permissive-2.0` for the crate `webpki-roots` only, with a cargo-deny exception. The general allow list does not change:

   ```toml
   [[licenses.exceptions]]
   crate = "webpki-roots"
   allow = ["CDLA-Permissive-2.0"]
   ```

2. Each release package includes the CDLA-Permissive-2.0 text in its third-party license notice (condition 2.1 below). Planned with the release work (ADR 0010).

## Facts

From the `LICENSE` file in the `webpki-roots` 1.0.12 package ([repository](https://github.com/rustls/webpki-roots)):

- 1.1: a recipient may use, modify and share the data.
- 2.1: a recipient may share the data "so long as the Data Recipient makes available the text of this agreement with the shared Data".
- 3.1: no restriction on results.
- 4.1: no warranty.

It has no copyleft term and no field-of-use limit. The obligation is the same kind as the MIT notice: ship the license text.

## Alternatives

| Option | Result | Reason |
|--------|--------|--------|
| Exception for this crate only | Chosen | Smallest change. Any other crate with this license still fails. |
| Add CDLA-Permissive-2.0 to the general allow list | Not chosen | Wider than needed. |
| Turn off the dependency with a feature | Not possible | Both links are not optional in iroh 1.6.0. |
| `[patch]` a fork of `iroh-relay` without it | Rejected | A fork of a network crate to maintain on each iroh update. |
| Replace iroh | Rejected | Reopens ADR 0003 for a data license. |

## Consequences

- The exception is in `deny.toml` (2026-12-09). `cargo deny check` passes on `licenses`.
- Point 2: the `release` workflow generates `THIRD_PARTY_LICENSES.txt` with cargo-about (2026-12-09) and puts it in each package. The workflow fails if the CDLA-Permissive-2.0 block or `webpki-roots` is missing.
