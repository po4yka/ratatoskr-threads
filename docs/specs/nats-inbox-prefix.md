# NATS inbox prefix

How the service receives JetStream replies under the deployed broker ACL.

- `nats::connect`, the only function that opens the broker connection, sets the inbox prefix `_INBOX_threads`
  with and without an nkey seed. The Threads identity
  can subscribe only below that prefix, so a connection without it never receives a JetStream reply.
- `deploy/nats/identity.conf` is a copy of the `THREADS` stanza of the deployed ACL.
- With only that stanza, the service can connect with its nkey, verify its two durables, pull a message
  and publish an operation report with an acknowledgement.
