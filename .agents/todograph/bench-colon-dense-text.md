---
id: bench-colon-dense-text
description: Add a colon-dense bench input to measure verification cost of colon-based scheme discovery
status: open
priority: 2
type: task
tags: [perf]
created_at: 2026-12-24T06:41:02.825270964Z
updated_at: 2026-12-24T06:41:02.825270964Z
---
The default http/https matcher scans for ':' with memchr and verifies the preceding scheme bytes. Existing benches use URL-sparse text. Add an input with dense colon candidates and false scheme prefixes to quantify the verification cost.