# Blob deletion

How the raw objects of this service are kept and deleted. A raw object is the exact answer of the official
API or the exact archive of a Data Export. The library implements this; the service starts no worker for it
yet. No lane downloads media, and the archive holds no media bytes.

- The raw store is a directory of files that are named by their SHA-256 digest. A second write of the same
  bytes gives the same file, and no file is ever changed.
- A deletion queues a task for each raw object that it releases, in its own transaction.
- A task deletes the bytes only when no raw object and no export run refers to them. When one of two
  references goes, the bytes stay readable for the other.
- A deletion that fails stays `pending` with a closed failure class and can be tried again. A task is
  `complete` only when the bytes are deleted or verified absent.
- What remains is audit data: counts and states.
- Planned: a worker that runs the queued tasks.
