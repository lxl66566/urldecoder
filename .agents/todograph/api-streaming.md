---
id: api-streaming
description: "No streaming decoder: URL spanning read chunks cannot be decoded without buffering the whole input"
status: done
priority: 3
type: task
created_at: 2026-12-24T04:41:43.979370808Z
updated_at: 2026-12-24T05:17:06.981618796Z
done_at: 2026-12-24T05:17:06.981618796Z
---
`decode_slice_to_writer` requires the entire input in memory; `Read -> Write` streaming needs carry-over state for a URL split across chunk boundaries. Also expose parallel batch file decoding (`decode_files`) from the library instead of keeping rayon/glob logic in the bin target.