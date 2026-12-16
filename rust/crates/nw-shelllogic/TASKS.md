# nw-shelllogic TASKS (single owner, no fan-out: one crate, one file set)

| id | description | inputs | outputs | deps | wave | status |
|---|---|---|---|---|---|---|
| T1 | validators + JS coercions | main.js:1263-1340 | src/validate.rs | - | 1 | done |
| T2 | cmd verb table + open URL policy | main.js:1292,1350-1421,1482-1536; k1_open_regression | src/cmd.rs | T1 | 1 | done |
| T3 | fsgate | fsgate.js; fsgate_regression | src/fsgate.rs | - | 1 | done |
| T4 | daylog | daylog.js; daylog_regression | src/daylog.rs | - | 1 | done |
| T5 | dock/tab geometry | main.js:785-1007,1685-1702; tab_bleed_regression | src/geometry.rs | T1 | 1 | done |
| T6 | position.json | main.js:853-855,1093-1125 | src/position.rs | T5 | 2 | done |
| T7 | shell state machine (startup/resize/drag/drag-end/scale/relocate) | main.js:66-95,1052-1091,1546-1669,1709-1740 | src/shell.rs | T5,T6 | 2 | done |
| T8 | pass-through hit test | passThrough.js; pass_through_regression | src/passthrough.rs | - | 1 | done |
| T9 | fmt/clippy/test + report | all | wave3/nw-shelllogic.md | T1-T8 | 3 | done |
