# Weft

Picture two people editing the same note on a train right as it enters a tunnel. Neither person sees an error dialog, and both keep typing while their connections are gone. When the train leaves the tunnel and both devices come back online, their edits weave back together without overwriting a word or forcing anyone to pick a winning copy.

Weft is a real-time collaborative Markdown editor that works offline. Its name comes from weaving, where weft threads run crosswise to bind a fabric together. Under the hood, Weft uses a Conflict-free Replicated Data Type, known as a CRDT. Instead of relying on one central computer to referee whose edit came first, a CRDT stamps every inserted or deleted character with a unique ID and records which characters sat beside it when it was typed. Because every copy applies the exact same placement rules, all replicas arrive at the identical text regardless of the order updates arrive over the network.

One Rust CRDT engine powers both sides of the application. The `weft-core` crate compiles to WebAssembly inside the browser and to native machine code inside the `weft-server` WebSocket server, so the browser tab and the server run the exact same merge logic.

## Two ways to write

Weft supports instant anonymous scratchpads alongside private, account-backed notes.

- **Temporary shared docs.** Open `/d/<slug>`, or visit `/` while signed out, and start typing with no account required. Share the URL or its QR code so others can join with live cursors, selections, and a status pill showing whether edits are live, offline, or syncing. IndexedDB keeps your local state intact across reloads, and a history scrubber lets you replay the document from start to finish or restore an earlier version as new edits.
- **Weft Wall for private notes.** Sign in to see a masonry grid of your saved notes at `/`, backed by SQLite full-text search, pinning, color tags, archiving, and offline note creation. Paste, drop, or pick images into any private note to have the browser downsize them to WebP or JPEG, upload them to `/api/files`, display them inline below their Markdown source, and show them as card covers on the Wall. Admins can manage users at `/admin` and create reusable invite keys for `/join`.
- **Live Markdown styling.** The editor styles headings, bold text, italics, strikethrough, inline code, fenced code blocks, lists, clickable links, and interactive task checkboxes inline as you type. Raw syntax marks like `#`, `**`, `_`, `~~`, and `` ` `` stay hidden so the page reads cleanly, and reappear on whichever line your cursor is editing.
- **Command palette and exports.** Press `Cmd+K` or `Ctrl+K` to switch notes, toggle light or dark theme, enter focus mode, copy HTML, or download Markdown. You can also fetch any anonymous document with `curl /api/docs/<doc_id>/export.md`, or run `weft-server export-notes` to export a user's private notes with YAML front matter and relative image paths.

## Run it locally

You need [Rust](https://rustup.rs) and [Node.js](https://nodejs.org) 20+.

```bash
# one-time setup
rustup target add wasm32-unknown-unknown
cargo install wasm-pack
(cd web && npm install)

# build and run
./scripts/build-wasm.sh
(cd web && npm run build)
cargo run --release -p weft-server
```

Then open <http://localhost:7878> in two browser windows and type in both.

Docs are saved in `./data`. Set `WEFT_ADDR` to change the address, which defaults to `0.0.0.0:7878`.

For local development with hot reload, run `./scripts/dev.sh`. That script builds a dev WebAssembly bundle, starts `weft-server` on port `7878`, and starts the Vite dev server on port `5173` with `/ws` and `/api` proxied to `weft-server`.

To enable accounts and Weft Wall locally, set `WEFT_BOOTSTRAP_TOKEN` to a secret of at least 32 characters before starting `weft-server`, then open `/setup` to create the first admin account.

## How the architecture fits together

```text
 Browser tab                                   Server (weft-server)
+------------------------------+             +------------------------------+
| UI (src/ui, CodeMirror 6)    |             | axum: /ws/:doc  /api  static |
|   ^ changes      | edits     |             |            |                 |
| DocSession (src/sync, TS)    |  WebSocket  |   Room (weft-sync, sans-IO)  |
|   | IndexedDB  <-+           |<---binary-->|            |                 |
| weft-wasm - weft-sync - core |   frames    |   weft-core Doc (replica)    |
+------------------------------+             +------------------------------+
                                                           |
                                                DocStore: append-only log
                                                weft.db: SQLite metadata
```

- **Sequence CRDT.** `weft-core` implements a FugueMax list CRDT with run-length-encoded items, UTF-16 code unit offsets matching CodeMirror and JavaScript strings, and tombstones with operation IDs so a single `StateVector` identifies any version for delta sync and time travel. Out-of-order updates wait in a pending queue capped at 100,000 units or 8 MiB until their dependencies arrive.
- **Sans-IO sync protocol.** `weft-sync` encodes messages with `postcard` over WebSocket binary frames. Because `ClientSession` and `Room` touch no sockets directly, the deterministic network simulator in `crates/weft-sync/tests/sim.rs` tests random partitions, dropped connections, duplicate frames, reordered delivery, and server restarts to verify that every replica converges.
- **Durable storage.** `weft-server` stores each anonymous document in `./data/docs/` and each private note in `./data/notes/` as an append-only log of CRC32-checksummed records, ignoring any torn tail left by a crash. Logs compact atomically through a temporary file, `fsync`, and rename. User accounts, 30-day sliding sessions, invite key hashes, FTS5 note metadata, and uploaded image records live in `./data/weft.db`, with image blobs stored by SHA-256 hash in `./data/files/`.

## Project layout

- `crates/weft-core`: the CRDT engine, with no IO and no `serde` dependency
- `crates/weft-sync`: the sync protocol, sans-IO state machines, and network simulator tests
- `crates/weft-server`: the WebSocket server, append-only `DocStore`, SQLite API, and `export-notes` command
- `crates/weft-wasm`: browser bindings over `weft-core` and `weft-sync`
- `web/`: the editor app built with TypeScript, CodeMirror 6, Vite, and an offline service worker

## Configuration and operations

All server settings are optional environment variables:

| Variable | Default | Purpose |
|---|---|---|
| `WEFT_ADDR` | `0.0.0.0:7878` | Bind address for HTTP and WebSockets |
| `WEFT_DATA_DIR` | `./data` | Directory holding `docs/`, `notes/`, `files/`, and `weft.db` |
| `WEFT_STATIC_DIR` | `./web/dist` | Directory of built frontend assets |
| `WEFT_ANONYMOUS_DOCS` | `true` | Set to `false` to disable `/ws/:id`, anonymous exports, and saving docs to the Wall |
| `WEFT_BOOTSTRAP_TOKEN` | unset | Minimum 32-character token enabling `/api/auth/setup` when zero users exist |
| `WEFT_ALLOWED_ORIGINS` | empty | Comma-separated extra allowed `Origin` values or bare hosts |
| `WEFT_LIMIT_CONNS` | `10000` | Maximum concurrent WebSockets server-wide |
| `WEFT_LIMIT_CONNS_PER_IP` | `64` | Maximum concurrent WebSockets per client IP, with IPv6 grouped by `/64` |
| `WEFT_LIMIT_MSG_RATE` | `300` | Sustained incoming WebSocket messages per second per connection |
| `WEFT_LIMIT_MSG_BURST` | `600` | Token-bucket burst size per connection |
| `WEFT_LIMIT_HELLO_SECS` | `10` | Seconds a WebSocket has to send a valid `Hello` frame |
| `WEFT_LIMIT_DOC_BYTES` | `16777216` | Maximum stored log size per document, 16 MiB |
| `WEFT_LIMIT_ROOMS` | `2000` | Maximum documents kept loaded in memory |
| `WEFT_LIMIT_FILE_BYTES` | `10485760` | Maximum size of one uploaded image, 10 MiB |
| `WEFT_LIMIT_USER_FILES_BYTES` | `1073741824` | Maximum total uploaded image storage per user, 1 GiB |

To export one user's private notes as plain Markdown with YAML front matter and relative image links, run:

```bash
weft-server export-notes --data-dir ./data --user <username> --out ./exported-notes
```

This command opens `weft.db` in read-only mode and reads append-only note logs without requiring you to stop a running server.

## Security and known limits

- **Pastebin link access for anonymous docs.** Anyone with an anonymous `/d/<slug>` URL can read and edit that document, so do not put secrets in anonymous docs.
- **Session-gated private notes.** Private notes on `/ws/n/:id` and `/api/notes` require an `HttpOnly`, `SameSite=Lax` session cookie belonging to the owner, with Argon2id password hashing and login rate throttling. Anonymous docs may use at most three-quarters of the connection and room caps, which reserves capacity for signed-in note owners.
- **No end-to-end encryption yet.** The server holds a plain CRDT replica for every document so it can merge updates, export Markdown, and index note text. Opt-in end-to-end encryption is tracked in [docs/roadmap/02-security.md](docs/roadmap/02-security.md).
- **Self-hosting behind TLS.** Run `weft-server` bound to localhost behind a TLS reverse proxy. The server reads `X-Forwarded-For` only when the TCP peer is loopback.

Please report security vulnerabilities privately to the maintainer on GitHub instead of opening a public issue. See [SECURITY.md](SECURITY.md) for more details.

## Contributing

Clone the repository and run the full Rust and web checks locally:

```bash
git clone https://github.com/irfanalimd/weft.git
cd weft

# Rust tests, formatting, and lints
cargo test --workspace
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings

# WASM package and TypeScript checks
./scripts/build-wasm.sh
(cd web && npm install && npm run typecheck && npm run build)
```

To run the full 10,000-seed fault-injection suite or the live WebSocket smoke test against a running `weft-server`:

```bash
cargo test --release -p weft-sync --test sim -- --ignored
node web/scripts/smoke.mjs ws://localhost:7878
```

When preparing a pull request:

1. Read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) before modifying public types or wire messages, because the Rust crates and TypeScript share the frozen contracts.
2. Keep `crates/weft-core` free of IO, async code, and `serde` so the WebAssembly bundle stays small.
3. Import session and WASM bindings into `web/src/ui/` only through `web/src/sync/index.ts`.
4. Verify that `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, and `npm run typecheck` inside `web/` pass before opening your PR.

## License

MIT. See [LICENSE](LICENSE).
