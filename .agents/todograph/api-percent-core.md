---
id: api-percent-core
description: URL scanner is hardcoded; expose URL-agnostic percent decoding and configurable URL matching
status: done
priority: 2
type: task
created_at: 2026-12-24T04:41:43.971742944Z
updated_at: 2026-12-24T05:17:06.981265124Z
done_at: 2026-12-24T05:17:06.981265124Z
---
Only `http://`/`https://` substrings are decoded; bare percent-encoded payloads, other schemes, and custom delimiters cannot be handled. Also no strict mode for invalid escapes (bad `%ZZ` silently passes through) and no `+`-as-space for form-urlencoded input. Expose `decode_percent(&[u8])` plus a configurable URL matcher / charset.