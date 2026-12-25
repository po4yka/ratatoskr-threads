# Connection of a Threads account

How an operator connects the Threads account of a user, how the token lives, and when a new grant is needed.
The token is used for one purpose: to [read the own posts](own-account-sync.md).

## What Threads must have

- A Meta app with the use case for the Threads API and a registered redirect address. The browser must be able
  to go to that address and nothing has to answer there.
- The account of the user has the role **Threads Tester** in the app and accepted it in the settings of
  Threads. Then the user can give the permission without an App Review.
- The profile of the user is public. Meta keeps the grant of a private profile for 90 days, and a refresh
  does not extend it, although it succeeds. The refusal after 90 days is normal there: the user gets the
  notification and connects again.
- From 2027-03-22 only the public profile of an adult can use the API. Meta takes the tokens of every other
  account back, and such an account cannot be connected
  ([changelog of 2026-12-22](https://developers.facebook.com/documentation/threads/changelog)).

Two things are not proven before the first real connection, because no page of Meta says them: that an account
without a professional profile works, and that the listing answers for a private profile.

## Configuration

| Key | Value |
|---|---|
| `RATATOSKR__THREADS_APP__APP_ID` | the numeric identifier of the app |
| `RATATOSKR__THREADS_APP__APP_SECRET_PATH` | the absolute path of the file with its secret |
| `RATATOSKR__THREADS_APP__REDIRECT_URI` | the registered address: `https://`, without a query and a fragment |
| `RATATOSKR__THREADS_APP__TOKEN_KEY_PATH` | the absolute path of the file with the key of the stored tokens: 64 hexadecimal digits |
| `RATATOSKR__STORAGE__RAW_OBJECT_ROOT` | the absolute path of the directory for the answers of the API and the archives of Data Exports |

- When one of the first four keys is set, all five are required. Without the four, nothing can be connected and nothing is
  read.
- The service reads the token key at the start and refuses to start with a missing or a wrong one (exit 78).
  Only the command `connect` reads the app secret.
- A token does not open with another key. After a change of the key the account needs a new grant.

## Commands

`ratatoskr-threads-archive connect <user-uuid>`

1. It checks the database, the app secret and the key.
2. It prints the authorization address with a fresh random state. The only permission that it asks for is
   `threads_basic`.
3. The operator opens the address, allows the access, and pastes the whole address to which the browser was
   sent back into the standard input. The `#_` that Meta appends is ignored.
4. It compares the address and the state, exchanges the code for a token of one hour and that one for a token of 60 days,
   asks for the name of the account, stores the token and prints `Connected @name.`

`ratatoskr-threads-archive disconnect <user-uuid>` deletes the token and ends the reading. It keeps the posts.
Meta documents no call that takes a permission back, so the command says to remove the app in the settings of Threads.

- The state lives in the process of the command alone, so an address of another run is refused.
- A user has one connection at a time. A second `connect` with the same account replaces the token. With
  another account it is refused until `disconnect`. An account that belongs to another user is refused.
- A command that fails stores nothing. A code works once, so the operator starts again.
- The exit codes are `0`, `1` for a failure, `2` for a wrong call and `78` for a wrong configuration.
- No route and no listener takes part.

## The stored token

- The token is encrypted with AES-256-GCM and a fresh nonce. The account is part of the authenticated data, so
  an envelope of another account does not open.
- Meta takes the token and the app secret as query parameters or as a form. No log, error, metric, event or argument holds
  them, a code, a state or a request address. An error holds a class and the numeric code of Meta, never its text.
- The client talks to `graph.threads.com` alone, follows no redirect, and reads at most 4 MiB.
- Threads gives no second token for the refresh: the token refreshes itself.
- `credential_audit` keeps `connected`, `refreshed`, `disconnected` and `reauthorization_required` with the time.

## Refresh

- A token of 60 days is refreshed when it has 30 days left. A refresh waits at least 24 hours after the last one, because Meta
  refuses an earlier one.
- When Meta gives no answer, limits the calls or has a fault, the token stays in use and the refresh is tried again after 6 hours: about
  120 tries before the end.
- A refreshed token replaces the stored one in one transaction.

## When a new grant is needed

- The account gets the state `reauthorization_required` when Meta refuses the token or the permission (codes
  10, 102, 190 and 200 to 299, or a `401`), when the token expired, or when it does not open with the key.
- In one transaction the token is deleted, the state and the audit change, and one
  `platform.notification.raised.v1` for the user is queued, with the class `operation_failed`. It names the account and says to connect it again. No second one follows, because no
  run takes place without a token. After a new `connect`, a new refusal is a new notification.
- An answer about a token that was replaced in the meantime changes nothing.
- The process and its readiness are not affected.
