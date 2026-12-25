# Permalink canonicalization

Which addresses of a Threads post a capture and a Data Export may name, and the one canonical permalink that each gives.
Canonicalization works on text only: it makes no network request and does not guess or repair.

## Accepted forms

`<scheme>://<host>/@<handle>/post/<code>` and `<scheme>://<host>/t/<code>`, where:

- the scheme is `http` or `https`;
- the host is `threads.net`, `www.threads.net`, `threads.com` or `www.threads.com`, in any letter case;
- a port, if present, is `80` or `443`, with either scheme;
- the handle has 1 to 30 ASCII letters, digits, periods or underscores;
- the post code has 1 to 128 ASCII letters, digits, underscores or hyphens;
- the whole input, with its query and fragment, has at most 2048 characters.

## Canonical value

- The first form gives `https://www.threads.net/@<handle>/post/<code>`, and the second one
  `https://www.threads.net/t/<code>`. Only a request to Threads could tell the handle of the second one.
- The code alone is the identity of a post, so both forms are one post for its owner, with one `source_id`. The
  library shows the address with the handle as soon as a capture, an export or the official API of that owner gave
  one.
- The handle becomes lowercase, so its letter case never changes identity. The post code keeps its case,
  so two codes that differ only in case are two posts.
- The port, the query, the fragment and trailing slashes are dropped. The query and the fragment are not
  validated: a percent-escape or a non-ASCII character in them does not make the input fail.
- The result also carries the original input, byte for byte.

## Refusals

Every other input fails with a typed error that names the first broken rule, and gives no permalink.

| Rule | Example |
|---|---|
| Length | the input has more than 2048 characters because of a long query |
| Invalid URL or scheme | no `://`; `ftp` |
| ASCII, percent-encoding | a non-ASCII character or a `%` in the authority, the handle or the path |
| Port | any port except `80` and `443` |
| Host | another host, or a subdomain of an accepted one |
| Path shape | a profile URL, or neither `/post/` nor `/t/` before the code |
| Handle or post code | empty, too long (31 or 129 characters) or a character outside the grammar |
