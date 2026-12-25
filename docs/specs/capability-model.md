# Capability model

What each way of acquiring Threads data can do, and the strongest claim it may make about saved state. The
table with the reasons is in [`CAPABILITY_MATRIX.md`](../CAPABILITY_MATRIX.md).

## Modes

| Mode | Status | Wire methods | Authority ceiling |
|---|---|---|---|
| `ExplicitCapture` | `Supported` | `share_extension`, `browser_extension`, `sent_link`, `telegram_capture` | `explicit_user_capture` |
| `PublicResolution` | `NotSupported` | `public_resolution` | `explicit_user_capture` |
| `OwnAccountSync` | `Supported` | `official_api` | `authoritative_platform_state` |
| `DataExport` | `Supported` | `data_export` | `export_observation` |
| `LegacyImport` | `Planned` | `legacy_import` | `legacy_observation` |

- `Supported` speaks of the code. The product offers `ExplicitCapture`. A user cannot
  start `DataExport`, whose entry point waits for a decision of the owner, and the product does not offer
  `OwnAccountSync`.
- `PublicResolution` stays in the table because the contract has its method. The owner decided that a capture
  asks the provider nothing, so no lane uses it.
- These five modes are the complete set. A lookup answers for each one with `Supported`, `Planned` or
  `NotSupported`.
- A mode stays `Planned` until its lane exists, and a reviewed test changes with the status.
- No lookup or conversion raises a record above the ceiling of its mode.
- Account discovery reads this table. It reports an unsupported entry as unavailable, whatever scope the
  provider granted, and it never starts a synchronization.

## Native Saved list

Native Saved-list synchronization is `NotSupported`: no supported provider surface exposes the personal Saved
list. No mode can claim that an explicit capture proves native Saved membership.

## Shared vocabularies

- The saved-authority values equal the `SavedAuthority` values of `ratatoskr-social-contracts` at the pinned
  revision.
- The acquisition methods contain each `AcquisitionMethod` of that crate once, plus the one Threads extension
  `telegram_capture`. Exactly one mode produces each method.

## Upstream status and preservation

What Threads last reported and what Ratatoskr holds are separate types with no implicit conversion. No upstream
value changes the preservation state: a deletion upstream never demotes content that is already preserved.
