---
id: api-write-strategy
description: safe feature picks atomic vs in-place at compile time; make it a runtime option and return outcome
status: done
priority: 2
type: task
created_at: 2026-12-24T04:41:43.974147446Z
updated_at: 2026-12-24T05:17:06.981381024Z
done_at: 2026-12-24T05:17:06.981381024Z
---
`safe` is a default feature that changes write strategy and throughput; library users cannot choose per call, and `decode_file` returns `()` with no changed/stats. Provide `WriteStrategy::{InPlace, Atomic}` in options and a `FileOutcome` (changed, bytes). Also expose `&mut [u8]` output API so callers can decode into a reusable buffer without allocating.