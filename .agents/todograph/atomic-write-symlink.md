---
id: atomic-write-symlink
description: Atomic write replaces a symlink input path with a regular file; decide follow-symlink behavior
status: done
priority: 3
type: task
tags: [file-io]
assignee: lane-g
created_at: 2026-12-24T06:41:02.827990039Z
updated_at: 2026-12-24T07:06:17.684254629Z
done_at: 2026-12-24T07:06:17.684254629Z
---
WriteStrategy::Atomic persists a temporary file over the given path, so symlink inputs are replaced by regular files. Decide whether to follow symlinks or document the current behavior.