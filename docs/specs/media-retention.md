# Media retention

When Ratatoskr may keep the bytes of Threads media, how it states what it holds, and how it reclaims
storage. The library implements the rules; the service starts neither an archival nor a cleanup worker yet.

## Admission

- Media metadata and media bytes are separate. Every observation starts as metadata-only and downloads
  nothing.
- Archival needs a request of the owner, an explicit user action and a positive answer to each check: acquisition lane,
  rights, media kind, MIME type, URL lifetime, declared size, the per-object limit and the owner's remaining
  storage.
- One failed or unknown check keeps the record metadata-only and returns a bounded refusal reason. No fetch
  starts, no partial blob is stored, and the record never claims complete media.
- Planned: a retention policy that the owner enabled can authorize archival without a separate action.

## Verification

- Only JPEG, PNG and MP4 bytes can be archived.
- Before a record counts as archived, the service checks that the final URL is HTTPS, that the size fits the
  lease, that the length equals the declared length and that the SHA-256 digest matches. A mismatch leaves the
  record without a blob reference. The failure holds no credential and no body.
- Provider media and files that a user uploads have separate provenance, and one never replaces the other. A
  screenshot that a user uploads for an unavailable post never counts as media fetched from the provider.
- Planned: check the redirect chain, and the dimensions or duration when they are known.

## Expiry and cleanup

- Retention follows stored policy decisions and deadlines, never provider absence.
- A blob is deleted only when no raw object, media record or export run references it. When one of two
  references to the same digest expires, the bytes stay readable for the other.
- A failed blob deletion stays pending and can be retried without restoring the media record. It is complete
  only when the bytes are deleted or verified absent.
- What remains is audit data without sensitive content: counts and the policy reason.
- Planned: a worker that applies expiry deadlines and then reduces or removes the media record, so that it never
  claims bytes that are gone. Today the library only computes the plan for one record.
