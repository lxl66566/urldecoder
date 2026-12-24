---
id: api-observer
description: "Move verbose logging out of cfg params: generic observer, zero-cost NoOp, no stdout in lib"
status: done
priority: 2
type: task
created_at: 2026-12-24T04:41:43.976669521Z
updated_at: 2026-12-24T05:17:06.98148949Z
done_at: 2026-12-24T05:17:06.98148949Z
---
`DecodeLogger` leaks CLI bookkeeping (`&AtomicUsize` params on `decode_file`) and `VerboseLogger` writes ANSI directly to `io::stdout().unwrap()` from the library. Make logging a generic observer parameter (`NoOp` default, monomorphized away) and let the caller supply the output sink / receive change records.