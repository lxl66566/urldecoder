---
id: api-decoded-cow
description: decode_str returns (String, bool) and always allocates; return borrowed Cow when unchanged
status: done
priority: 2
type: task
created_at: 2026-12-24T04:41:43.96925856Z
updated_at: 2026-12-24T05:17:06.981150486Z
done_at: 2026-12-24T05:17:06.981150486Z
---
`decode_str` copies and allocates even when nothing changes, and the bare `bool` return is easy to misread. Offer `Decoded { text: Cow<'_, str>, changed: bool }` (or `Option<Cow>`): zero copy on no-op, same allocation behavior on change.