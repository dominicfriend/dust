# AGENTS.md — Contributor & Agent Guide to `dust`

`dust` (`du-dust`) is an intuitive, visual CLI alternative to Unix `du` (disk usage) written in Rust. It presents directory trees sorted by size with percentage bars and color indicators so users can quickly identify what is consuming disk space without piping through `sort` or `head`.

---

## 1. Tech Stack & Dependencies

* **Language Edition**: Rust 2024 edition ([Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml))
* **CLI Framework**: [`clap`](https://crates.io/crates/clap) (v4 with derive features)
* **Parallelism**: [`rayon`](https://crates.io/crates/rayon) (thread-pool and scoped tasks)
* **Terminal UI**:
  * [`terminal_size`](https://crates.io/crates/terminal_size) for terminal dimensions
  * [`nu-ansi-term`](https://crates.io/crates/nu-ansi-term) and [`lscolors`](https://crates.io/crates/lscolors) for color output
  * [`unicode-width`](https://crates.io/crates/unicode-width) for multi-byte column alignment
* **Hashing**: [`rustc-hash`](https://crates.io/crates/rustc-hash) (`FxHashSet`, `FxHashMap`) for fast primitive and path key hashing
* **Global Allocator**: [`mimalloc`](https://crates.io/crates/mimalloc) (`MiMalloc` configured in [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs#L47-L48)) for low-contention multi-threaded allocations
* **Regex & Time**: [`regex`](https://crates.io/crates/regex) (`RegexSet` for single-pass pattern filtering) and [`chrono`](https://crates.io/crates/chrono) (filetime formatting and timestamp filtering)
* **Configuration**: [`config-file`](https://crates.io/crates/config-file) and [`serde`](https://crates.io/crates/serde) for TOML/YAML configuration parsing

---

## 2. Codebase Architecture

The core implementation lives in [`src/`](file:///Users/dominicfriend/github/dust/src):

| Module | Description |
|---|---|
| [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs) | Application entry point: configures `mimalloc` global allocator, parses CLI arguments, compiles `RegexSet` filters and precomputes `has_any_filter`, initializes Ctrl-C handler and Rayon thread pool, invokes traversal, triggers filtering, and streams output to locked stdout with clean broken-pipe handling. |
| [src/cli.rs](file:///Users/dominicfriend/github/dust/src/cli.rs) | Defines the [`Cli`](file:///Users/dominicfriend/github/dust/src/cli.rs#L11) struct with clap attributes for all command-line options and flags. |
| [src/config.rs](file:///Users/dominicfriend/github/dust/src/config.rs) | Loads configuration files (`~/.config/dust/config.toml`) and merges them with command-line flags (including `ignore-directory`, `invert-filter`, overflow/partial-match validation for `min-size`, and ambiguous local midnight handling). |
| [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs) | Multi-threaded filesystem traversal engine using `rayon::scope` and `PendingDir` with `OnceLock`-cached directory `MetadataTuple`, `has_any_filter` fast path, `filter_needs_metadata` single-stat threading, `get_entry_metadata` leaf `DirEntry::metadata()` path, Unix `--filecount` `d_ino` zero-stat fast path, `FxHashSet` ignored directories, `PAR_ITER_THRESHOLD = 128`, batched progress updates, in-place inode deduplication ([`clean_inodes_in_place`](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L151)), and permission error recording. |
| [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs) | Defines the compact [`Node`](file:///Users/dominicfriend/github/dust/src/node.rs#L27-L30) enum (`Node::File(`[`FileNode`](file:///Users/dominicfriend/github/dust/src/node.rs#L11-L15)`)` with `Box<Path>` leaf names / `Node::Dir(Box<`[`DirNode`](file:///Users/dominicfriend/github/dust/src/node.rs#L18-L24)`>)`) with inline accessors, non-recursive `PartialEq`/`Ord`, and [`build_node`](file:///Users/dominicfriend/github/dust/src/node.rs#L133-L153) / [`node_from_tuple`](file:///Users/dominicfriend/github/dust/src/node.rs#L155-L216) accepting cached `MetadataTuple`s and skipping redundant leaf-file filter checks. |
| [src/platform.rs](file:///Users/dominicfriend/github/dust/src/platform.rs) | Platform-specific metadata query logic defining [`MetadataTuple`](file:///Users/dominicfriend/github/dust/src/platform.rs#L17), [`get_entry_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L39) (`DirEntry::metadata()` fast path), syscall-free [`tuple_from_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L56) (Unix 512-byte block calculations vs. Windows file time conversion and reparse point handling), and Windows [`get_volume_serial`](file:///Users/dominicfriend/github/dust/src/platform.rs#L104) for `-x / --limit-filesystem`. |
| [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs) | Uses a [`BinaryHeap<&Node>`](file:///Users/dominicfriend/github/dust/src/filter.rs#L29) and `FxHashMap<&Path, &Node>` in [`get_biggest`](file:///Users/dominicfriend/github/dust/src/filter.rs#L23) / [`fill_remaining_lines`](file:///Users/dominicfriend/github/dust/src/filter.rs#L67-L97) to select the top $N$ largest entries fitting the terminal height, using in-memory `Node::is_dir()` / `Node::is_file()` checks (so renamed duplicate top-level directories work under `-D` without disk stats). |
| [src/filter_type.rs](file:///Users/dominicfriend/github/dust/src/filter_type.rs) | Aggregates disk usage by file extension / file type when `--file-types` (`-t`) is enabled. |
| [src/display.rs](file:///Users/dominicfriend/github/dust/src/display.rs) | Draws tree lines, formatted byte strings (rounding `9.95`–`9.99` cleanly to `10`), percent bars (`█`), and screen-reader accessible columns, streaming to `&mut impl Write` (`io::Result<()>`) with `MappedLocalTime` timestamp handling. |
| [src/display_node.rs](file:///Users/dominicfriend/github/dust/src/display_node.rs) | Intermediate representation of nodes prepared for rendering and lossy UTF-8 JSON serialization (`to_string_lossy()` so non-UTF-8 filenames do not panic in `-j` mode). |
| [src/progress.rs](file:///Users/dominicfriend/github/dust/src/progress.rs) | Progress spinner with rolling-window files/sec rate estimator ([`RateEstimator`](file:///Users/dominicfriend/github/dust/src/progress.rs#L87)), atomic counters ([`PAtomicInfo`](file:///Users/dominicfriend/github/dust/src/progress.rs#L59)), and error tracking ([`RuntimeErrors`](file:///Users/dominicfriend/github/dust/src/progress.rs#L77)). |
| [src/utils.rs](file:///Users/dominicfriend/github/dust/src/utils.rs) | Path normalization, directory simplification ([`simplify_dir_names`](file:///Users/dominicfriend/github/dust/src/utils.rs#L9)), platform-gated `get_filesystem_devices`, and `RegexSet` evaluation. |

---

## 3. Key Design Decisions & Invariants

1. **Flat / Non-Recursive Traversal**:
   Directory traversal in [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs) is non-recursive. Each directory gets a `PendingDir` task spawned into a `rayon::scope`. Descendants hold an `Arc` to their parent and decrement atomic counters when completed. This ensures $O(1)$ stack usage regardless of directory depth and prevents stack overflows on deeply nested directory trees.
2. **Inode Deduplication**:
   To prevent double-counting hard links, inode and device ID pairs `(u64, u64)` are tracked in an `FxHashSet`. Hard links with previously seen inodes are stripped in place via [`clean_inodes_in_place`](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L151) unless `--apparent-size` is requested.
3. **Compact `Node` Enum & `depth()` Invariant**:
   `Node::File(FileNode)` omits `children` and `depth` to reduce leaf memory usage, and `Node::depth()` returns `0` for files. Filtering code (e.g., `-D / --only-dir` in [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs)) must use `Node::is_dir()` / `Node::is_file()` rather than checking `depth() == 0`.
4. **Single-Stat Traversal & Cached Metadata**:
   `walk_dir` stats each directory once into `PendingDir::cached_metadata`, `process_entry` queries leaf metadata via [`get_entry_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L39) (`DirEntry::metadata()` — zero syscalls on Windows, `fstatat` relative to parent `dirfd` on Unix) and threads `MetadataTuple` through `ignore_file` to `build_node` when `filter_needs_metadata` is true, `has_any_filter` bypasses `ignore_file` on default walks, and Unix `--filecount` mode synthesizes `(entry.ino(), parent_dev)` with zero per-file stat syscalls when `-L` and metadata filters are off.
5. **Broken-Pipe & Non-UTF-8 Output Safety**:
   Output writes through a locked stdout handle and exits `0` quietly on `ErrorKind::BrokenPipe`; JSON output uses `to_string_lossy()` for non-UTF-8 paths.
6. **Quiet Permission Failures**:
   Unlike standard `du` which can flood stdout/stderr with permission errors, `dust` collects access errors into [`RuntimeErrors`](file:///Users/dominicfriend/github/dust/src/progress.rs#L77) and displays at most one summary warning by default (or full details if `--print-errors` is passed).
7. **Build-Time Generation**:
   [build.rs](file:///Users/dominicfriend/github/dust/build.rs) automatically regenerates man pages in [man-page/](file:///Users/dominicfriend/github/dust/man-page) and completion scripts in [completions/](file:///Users/dominicfriend/github/dust/completions) for Bash, Zsh, Fish, and PowerShell on every build.
8. **Always Build `x86_64-unknown-linux-gnu`**:
   Whenever building or verifying code changes, always build an `x86_64-unknown-linux-gnu` version too to guarantee Linux GNU compatibility ([.cargo/config.toml](file:///Users/dominicfriend/github/dust/.cargo/config.toml) configures the `x86_64-unknown-linux-gnu-gcc` linker).

---

## 4. Development & Testing Commands

* **Build debug binary**:
  ```bash
  cargo build
  ```
* **Build `x86_64-unknown-linux-gnu` binary**:
  Always build this target in addition to the host binary:
  ```bash
  cargo build --target x86_64-unknown-linux-gnu
  # or with cross if cross-compiling without a local GNU linker:
  cross build --target x86_64-unknown-linux-gnu
  ```
* **Run binary**:
  ```bash
  ./target/debug/dust [PATH]
  ```
* **Type-check (host & Linux GNU)**:
  ```bash
  cargo check
  cargo check --target x86_64-unknown-linux-gnu
  ```
* **Run test suite**:
  ```bash
  cargo test
  ```
* **Single-threaded debug mode**:
  Rayon thread count can be forced to a single thread for deterministic debugging:
  ```bash
  export RAYON_NUM_THREADS=1
  cargo test
  ```

---

## 5. Performance Improvements Documentation

* **Completed optimizations (#1–#15)**: See [COMPLETED_IMPROVEMENTS.md](file:///Users/dominicfriend/github/dust/COMPLETED_IMPROVEMENTS.md) (syscall elimination, `FxHashSet` ignore directories, `FxHashMap` display aggregation, `Box<Path>` leaf names, `mimalloc`, and `panic = "abort"` release profile tuning).
* **Proposed future optimizations (#16–#23)**: See [IMPROVEMENTS.md](file:///Users/dominicfriend/github/dust/IMPROVEMENTS.md).
