# Linux preview verification

## Classic workspace update

The updated [workspace](images/workspace.png) was checked on Linux x86-64 using an optimized executable copied outside the checkout. The browser loaded its assets from the executable. The locked web install, formatting, type checking and production build passed. The browser tests used temporary SQLite catalogs and blocked off-device requests. All 44 Rust checks and strict Clippy passed. Three memory-intensive sync tests now run one at a time after one of them failed during concurrent runs.

| Workflow | Coverage |
| --- | --- |
| Catalog | Add, edit, pin, copy SSH command, search folders, preview or cancel an import, apply an import and delete with confirmation |
| Navigation | Command palette with keyboard selection, retained sidebar state, host editor and the Quick Connect save path |
| Terminal | Two loopback OpenSSH clients, tab switching, keyboard resizing, stacked and side-by-side layouts, mobile grid fitting, independent socket cleanup and refusal to reconnect after a target change |
| Temporary host | Cancel before connecting, connect through Quick Connect, then verify the saved host count stayed unchanged |
| Additional visual checks | Reviewed empty, populated, editing, confirmation, import, assistant and phone views. A separate check loaded 1,000 synthetic hosts, searched nested folders and opened an editor. Checked page width at 320 through 1,920 pixels |

The terminal tests stop at the SSH identification exchange. Authentication, remote command execution and access to a real host remain outside this check. The mobile views were tested in a desktop browser using smaller viewports.

## Original preview baseline

The first preview was exercised at revision [b776e18](https://github.com/iharshr/rs-termix/commit/b776e18ea388cc8fc0865f3aefe182a562d3edd9) on Linux x86-64 with Rust 1.100.1, Node 26, OpenSSH 10.6 and headless Chrome 159. A separate [Linux CI run](https://github.com/iharshr/rs-termix/actions/runs/51007371696) built the project on a clean runner.

### Functional checks

| Test | Observed result |
| --- | --- |
| Rust workspace | 41 checks passed, including an MCP subprocess and a documentation example. Strict Clippy and formatting passed |
| Svelte | Formatting and production build passed. Type checking reported no errors or warnings |
| Browser catalog | Created, edited and deleted synthetic hosts, filtered the catalog and imported JSON. Checked token removal, missing authorization, disabled integrations, phone layout and no external asset requests |
| Terminal | Two system OpenSSH clients sent their SSH identification strings to a temporary loopback listener. Resized the split view to 390 pixels and back, verified the rendered grids fitted both widths, then disconnected and checked that both sockets closed |
| Termix migration | Ran the [documented sample](TERMIX-IMPORT.md#try-it-without-real-hosts) through the standalone CLI. Preview left zero hosts, apply persisted one and the next preview flagged a duplicate |
| Encrypted sync | Simulated two devices with separate SQLite databases and a mock remote. Tested encryption, deletion, conflicting edits, stale state, a changed remote revision and refusing a public repository |
| AI | Checked the outgoing request and response parsing with synthetic inputs. Verified that the request body included only the explicit message and model options |

The release binary ran from outside the checkout with embedded web assets. It measured 15,470,736 bytes. The operating system's SSH client and the browser are separate programs.

### Preliminary performance measurements

| Synthetic hosts | Rust process start to full host-list response | Rust process RSS after response | Warm browser navigation to rendered list |
| ---: | ---: | ---: | ---: |
| 0 | 5.0 ms | 9.7 MiB | Unmeasured |
| 100 | 5.6 ms | 10.0 MiB | 79 ms |
| 1,000 | 10.1 ms | 11.5 MiB | 230 ms |

The Rust measurements are medians of five warm process launches after one warm-up per size. Each run opened an existing SQLite file in a temporary memory-backed directory and returned the full authenticated host list on loopback. RSS was read from the process status about 120 ms after that response. The browser measurements are medians of three navigations after a warm-up in a running headless Chrome process at 1440 × 900. Measurement ended one animation frame after all expected rows appeared. A unique host search was checked at each size.

These samples exclude browser startup and memory, authentication to a real SSH host, active terminal traffic, AI inference and network sync. They cannot predict cold disk launches, mobile behavior or total desktop memory. The [M0 baseline task](ROADMAP.md#m0--foundation-and-feasibility) remains open for reproducible cold-start and process-tree measurements.
