---
id: bench-colon-dense-text
description: Add a colon-dense bench input to measure verification cost of colon-based scheme discovery
status: done
priority: 2
type: task
tags: [perf]
assignee: lane-i
created_at: 2026-12-24T06:41:02.825270964Z
updated_at: 2026-12-24T07:17:21.532589927Z
done_at: 2026-12-24T07:17:21.532589927Z
---
The default http/https matcher scans for ':' with memchr and verifies the preceding scheme bytes. Existing benches use URL-sparse text. Add an input with dense colon candidates and false scheme prefixes to quantify the verification cost.