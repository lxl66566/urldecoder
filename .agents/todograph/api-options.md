---
id: api-options
description: Replace positional bool params and cfg-conditional params with typed options structs (breaking, v3)
status: done
priority: 1
type: decision
created_at: 2026-12-24T04:41:43.966420524Z
updated_at: 2026-12-24T05:17:06.980879511Z
done_at: 2026-12-24T05:17:06.980879511Z
---
Public functions change arity when `verbose-log` is enabled (`#[cfg] ` params), so feature unification breaks downstream calls. Positional bools (`escape_space`, `dry_run`, `verbose`) are unreadable at call sites. Proposal: `DecodeOptions { space: SpaceMode, strict, plus_as_space, ... }`, `FileOptions { dry_run, strategy: WriteStrategy }`, Default impls; logger as generic observer instead of cfg param.