# NATS inbox prefix

How the service receives JetStream replies under the deployed broker ACL.

- Both constructors of the broker connection set the inbox prefix `_INBOX_threads`. The Threads identity
  can subscribe only below that prefix, so a connection without it never receives a JetStream reply.
- `deploy/nats/identity.conf` is a copy of the `THREADS` stanza of the deployed ACL.
- With only that stanza, the service can connect with its nkey, verify its durable, pull a message from it
  and publish an operation report with an acknowledgement.
