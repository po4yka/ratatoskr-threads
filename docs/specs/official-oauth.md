# Official OAuth

How Ratatoskr stores the official grant of a connected Threads account and which capabilities the
grant gives. The product does not offer this lane. The library implements this; the service does not start it yet, and no provider HTTP
adapter exists.

## Credentials

- The service encrypts the access token and the refresh token before they reach the database. No
  stored field holds a plaintext value.
- Each ciphertext is bound to its account and records the key version.
- Loading refuses an envelope that is malformed, tampered with, sealed for another account or sealed
  under another key version. The refusal exposes no credential value.

## Refresh

- A successful refresh replaces the encrypted grant, its scopes and its expiry in one transaction. The
  earlier credential can no longer be loaded as active.
- Planned: when the provider rejects the grant, the account moves to `reauthorization_required` and no
  new active credential is stored. The schema accepts the state and the audit event; no code sets them
  yet.
- Planned: refuse a refresh when the account is not connected. Today the library does not check the state, so
  a refresh of a revoked account makes it `connected` again.

## Revocation

- A confirmed revocation, in one transaction, deletes both ciphertexts and the expiry, empties the
  granted scopes, sets the account to `revoked` and adds an audit record without secrets.
- An uncertain provider answer is an error and keeps the local grant.

## Capabilities

- Discovery compares the granted scopes with the matrix in [`capability-model`](capability-model.md). It
  answers for each capability: available, or unavailable with a reason.
- Account identity and own-account synchronization need the scope `threads_basic`. Without it the reason
  names the missing scope.
- Native Saved-list synchronization is always unavailable, with the reason from the matrix, whatever the
  scopes are. Publishing is unavailable because it needs separate consent.
- A grant alone never starts own-content synchronization, proves native Saved-list membership or gives
  consent to publish.
- Planned: store the capabilities and the unavailable reasons. Discovery only returns them today, and the
  observed account type does not change the answer.

## API budget

- A budget observation belongs to an account and a provider endpoint class. It holds the remaining
  allowance, and the reset time and the provider request ID when the provider gives them.
- It never holds a credential or a response body.
- An invalid observation is refused, and the last valid one stays. The endpoint class has 1 to 64
  characters, the request ID at most 256, and the allowance is not negative.
- Planned: refuse an observation that contradicts itself. Only the limits above are checked today.
