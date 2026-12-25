# Threads connector threat model

## Assets

OAuth credentials, own/private content, captures/notes, relation graph, Data Exports, media, publishing authority, and privacy expectations.

## Threats and controls

- **Credential/account mix-up:** a fresh state in the process of one command, encrypted least-privilege tokens bound to their account, one owner for each account.
- **Token in a request address:** Meta takes the token as a query parameter. No error or log holds an address, the client follows no redirect, and one fixed host gets it.
- **Cost of a long history:** a fixed portion of own posts for each hour, planned in the database before each run.
- **Unauthorized write:** separate scope/consent, idempotency, current capability check, audit.
- **Privacy bypass/hidden scraping:** prohibit passwords/cookies/hidden endpoints; supported APIs only, and no provider request for a capture.
- **Malicious URL/archive:** strict classification plus file/count/size/decompression/path limits and isolated parsing.
- **Graph abuse/cycles:** bounded traversal, stable IDs, cycle detection, no recursive unbounded fetch.
- **Sensitive content leak:** owner authorization, protected blobs, safe events/logs, deletion propagation.
- **False authority:** typed acquisition/authority and accurate UI wording.
- **Capability drift:** refresh and graceful degradation.

Re-review for messaging, broad follower graph, automated publishing, private media retrieval, or public sharing.

## Item 9 controls and residual risk

- Shared content-addressed bytes are not deleted while referenced.
- The text of a capture comes from the device of its owner and is hostile, owner-scoped input. It is never part
  of the shared post record.
- Privacy operations bind owner and target under lock, keep audit content-free, erase ciphertext and
  content-bearing projections, and prevent late Knowledge completion from resurrection.
- A Data Export is hostile input. Its size and digest are checked while it arrives. Nothing is extracted, no name in it
  becomes a path, and one kind of file is decompressed into a bounded buffer.
- No cookie, private endpoint, or browser session of the service is used.
- Export reprocessing verifies retained hash/length and exact parser; dry-run cannot write. Reports
  exclude bodies, notes, credentials, raw bytes, and private filesystem paths.

Residual risk: the structure of an export comes from public parsers, and the synthetic archives may not cover a real one. Rollout keeps
apply disabled until authorized real-export review; rollback disables workers/apply while retaining
privacy facts, audit, and raw evidence required by policy. This tooling never changes database
schema versions and is not a database migration path.
