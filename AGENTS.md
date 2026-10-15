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
* **Hashing**: [`rustc-hash`](https://crates.io/crates/rustc-hash) (`FxHashSet`) for fast primitive key hashing
* **Configuration**: [`config-file`](https://crates.io/crates/config-file) and [`serde`](https://crates.io/crates/serde) for TOML/YAML configuration parsing

---

## 2. Codebase Architecture

The core implementation lives in [`src/`](file:///Users/dominicfriend/github/dust/src):

| Module | Description |
|---|---|
| [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs) | Application entry point: parses CLI arguments, initializes Ctrl-C handler and Rayon thread pool, invokes traversal, triggers filtering, and renders output. |
| [src/cli.rs](file:///Users/dominicfriend/github/dust/src/cli.rs) | Defines the [`Cli`](file:///Users/dominicfriend/github/dust/src/cli.rs#L11) struct with clap attributes for all command-line options and flags. |
| [src/config.rs](file:///Users/dominicfriend/github/dust/src/config.rs) | Loads configuration files (`~/.config/dust/config.toml`) and merges them with command-line flags. |
| [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs) | Multi-threaded filesystem traversal engine using `rayon::scope` and `PendingDir`. Handles inode deduplication and permission error recording. |
| [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs) | Defines the [`Node`](file:///Users/dominicfriend/github/dust/src/node.rs#L11-L17) tree struct representing files and directories (`name`, `size`, `children`, `inode_device`, `depth`). |
| [src/platform.rs](file:///Users/dominicfriend/github/dust/src/platform.rs) | Platform-specific metadata query logic (Unix 512-byte block calculations vs. Windows file time conversion and reparse point handling). |
| [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs) | Uses a [`BinaryHeap<&Node>`](file:///Users/dominicfriend/github/dust/src/filter.rs#L29) in [`get_biggest`](file:///Users/dominicfriend/github/dust/src/filter.rs#L23) to select the top $N$ largest entries fitting the terminal height. |
| [src/filter_type.rs](file:///Users/dominicfriend/github/dust/src/filter_type.rs) | Aggregates disk usage by file extension / file type when `--file-types` (`-t`) is enabled. |
| [src/display.rs](file:///Users/dominicfriend/github/dust/src/display.rs) | Draws tree lines, formatted byte strings, percent bars (`█`), and screen-reader accessible columns. |
| [src/display_node.rs](file:///Users/dominicfriend/github/dust/src/display_node.rs) | Intermediate representation of nodes prepared for rendering. |
| [src/progress.rs](file:///Users/dominicfriend/github/dust/src/progress.rs) | Progress spinner, atomic counters ([`PAtomicInfo`](file:///Users/dominicfriend/github/dust/src/progress.rs#L59)), and error tracking ([`RuntimeErrors`](file:///Users/dominicfriend/github/dust/src/progress.rs#L77)). |
| [src/utils.rs](file:///Users/dominicfriend/github/dust/src/utils.rs) | Path normalization, directory simplification ([`simplify_dir_names`](file:///Users/dominicfriend/github/dust/src/utils.rs#L11)), and regex evaluation. |

---

## 3. Key Design Decisions & Invariants

1. **Flat / Non-Recursive Traversal**:
   Directory traversal in [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs) is non-recursive. Each directory gets a `PendingDir` task spawned into a `rayon::scope`. Descendants hold an `Arc` to their parent and decrement atomic counters when completed. This ensures $O(1)$ stack usage regardless of directory depth and prevents stack overflows on deeply nested directory trees.
2. **Inode Deduplication**:
   To prevent double-counting hard links, inode and device ID pairs `(u64, u64)` are tracked in an `FxHashSet`. Hard links with previously seen inodes are stripped during tree cleaning unless `--apparent-size` is requested.
3. **Quiet Permission Failures**:
   Unlike standard `du` which can flood stdout/stderr with permission errors, `dust` collects access errors into [`RuntimeErrors`](file:///Users/dominicfriend/github/dust/src/progress.rs#L77) and displays at most one summary warning by default (or full details if `--print-errors` is passed).
4. **Build-Time Generation**:
   [build.rs](file:///Users/dominicfriend/github/dust/build.rs) automatically regenerates man pages in [man-page/](file:///Users/dominicfriend/github/dust/man-page) and completion scripts in [completions/](file:///Users/dominicfriend/github/dust/completions) for Bash, Zsh, Fish, and PowerShell on every build.
5. **Always Build `x86_64-unknown-linux-gnu`**:
   Whenever building or verifying code changes, always build an `x86_64-unknown-linux-gnu` version too to guarantee Linux GNU compatibility.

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

For a list of identified performance optimization opportunities (reducing redundant syscalls, optimizing parallel scheduling granularity, in-place tree cleaning, and memory footprint reductions), see [IMPROVEMENTS.md](file:///Users/dominicfriend/github/dust/IMPROVEMENTS.md).
