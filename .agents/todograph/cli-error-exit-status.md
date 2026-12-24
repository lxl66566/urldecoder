---
id: cli-error-exit-status
description: process_directory reports per-file errors and exits 0; decide aggregate error and exit status
status: open
priority: 2
type: task
tags: [cli]
created_at: 2026-12-24T06:41:02.826706456Z
updated_at: 2026-12-24T06:41:02.826706456Z
---
Per-file decode errors are printed to stderr while process_directory returns Ok(()). Decide whether any failure should produce a non-zero exit status or a summary error.