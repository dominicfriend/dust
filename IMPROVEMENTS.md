# Proposed Performance Improvements

This document outlines identified future performance, memory, syscall, and dependency optimization opportunities for `dust`. For already-implemented optimizations (#1–#15), see [COMPLETED_IMPROVEMENTS.md](file:///Users/dominicfriend/github/dust/COMPLETED_IMPROVEMENTS.md).

---

## 16. macOS Bulk Directory & Metadata Enumeration via `libc::getattrlistbulk`
**Status**: Planned<br>
**Impact**: High (macOS)<br>
**Primary Files**: [src/platform.rs](file:///Users/dominicfriend/github/dust/src/platform.rs), [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml)

### Problem
Even with `DirEntry::metadata()` using `fstatat(dirfd, name, AT_SYMLINK_NOFOLLOW)` (#9), scanning $N$ files on macOS still executes $\mathcal{O}(N)$ individual `fstatat64` syscalls on top of `getdirentries64`. On APFS, HFS+, SMB, and NFS mounts, acquiring per-vnode locks across hundreds of thousands of kernel round-trips is the primary wall-clock bottleneck.

### Proposed Solution
1. On `#[cfg(target_os = "macos")]`, open each directory with `libc::open(..., O_RDONLY | O_DIRECTORY | O_CLOEXEC)` and invoke `libc::getattrlistbulk` (`FSOPT_NOFOLLOW`) into a reusable 64 KiB 8-byte-aligned `thread_local!` buffer (`libc` is already compiled transitively in [Cargo.lock](file:///Users/dominicfriend/github/dust/Cargo.lock)).
2. Request `ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_NAME | ATTR_CMN_ERROR | ATTR_CMN_DEVID | ATTR_CMN_OBJTYPE | ATTR_CMN_FILEID` (conditionally adding `ATTR_CMN_MODTIME | ATTR_CMN_ACCTIME | ATTR_CMN_CHGTIME` only when time filters or `-m` are active) alongside `ATTR_FILE_LINKCOUNT | ATTR_FILE_TOTALSIZE | ATTR_FILE_ALLOCSIZE`.
3. Fall back automatically to standard `std::fs::read_dir` + [`get_entry_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L39) on `ENOTSUP`, per-entry `ATTR_CMN_ERROR`, or followed symlinks (`-L`).

### Pros & Cons
* **Pros**:
  * Collapses $1 + N$ syscalls per directory into $\lceil N / 400 \rceil$ syscalls (~50x–300x fewer syscalls), yielding 2x–5x wall-clock speedups on APFS NVMe and dramatic gains on network mounts.
  * Direct `libc` bindings with a `thread_local!` buffer avoid per-directory heap allocations and handle arbitrary non-UTF-8 `[u8]` `OsStr` filenames cleanly (unlike the `getattrlistbulk = "0.1"` crate, which allocates UTF-8 `String`s and fails on invalid UTF-8 bytes).
  * Zero net new crates in `Cargo.lock` (`libc v0.2` is already compiled).
* **Cons / Tradeoffs**:
  * Requires ~80–100 lines of `unsafe` FFI cursor parsing with strict 4-byte and 8-byte natural alignment handling according to `ATTR_CMN_RETURNED_ATTRS` bit order.
  * Platform-specific to macOS (`#[cfg(target_os = "macos")]`), creating an extra code path to maintain and unit-test alongside POSIX `read_dir`.

---

## 17. Linux Minimal-Mask `statx` with `AT_STATX_DONT_SYNC` via `rustix`
**Status**: Planned<br>
**Impact**: Medium–High (Linux, especially FUSE / ZFS / NFS / network storage)<br>
**Primary Files**: [src/platform.rs](file:///Users/dominicfriend/github/dust/src/platform.rs), [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml)

### Problem
On Linux, `std::fs::DirEntry::metadata()` invokes `statx` with `STATX_BASIC_STATS` (`TYPE | MODE | NLINK | UID | GID | ATIME | MTIME | CTIME | INO | SIZE | BLOCKS`) and default sync behavior. On network filesystems (NFS, CephFS, Lustre, SMB), FUSE mounts, and copy-on-write filesystems, populating unused `UID`/`GID`/`MODE` and timestamp fields or synchronizing attributes with remote servers adds substantial latency per file.

### Proposed Solution
1. Promote `rustix` (`features = ["fs"]`, already in [Cargo.lock](file:///Users/dominicfriend/github/dust/Cargo.lock) with `linux-raw-sys`) as a `[target.'cfg(target_os = "linux")'.dependencies]` entry.
2. Hold the open parent directory `OwnedFd` in [`walk_dir`](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L316-L430) and query entries via `rustix::fs::statx(&dir_fd, entry.file_name(), AtFlags::SYMLINK_NOFOLLOW | AtFlags::STATX_DONT_SYNC, mask)`.
3. Request only `StatxFlags::TYPE | StatxFlags::INO | StatxFlags::NLINK | StatxFlags::SIZE | StatxFlags::BLOCKS` by default, adding `MTIME | ATIME | CTIME` only when `-M` / `-A` / `-y` / `-m` is enabled, and falling back to `entry.metadata()` on `Errno::NOSYS` (kernels < 4.11).

### Pros & Cons
* **Pros**:
  * Safe Rust API (`rustix` enforces `AsFd` I/O safety with zero raw FD management and uses direct `linux-raw-sys` syscalls without `libc` wrapper overhead).
  * `AT_STATX_DONT_SYNC` + minimal attribute mask significantly accelerates scans over NFS/SMB/FUSE/container overlay mounts (a primary use case highlighted in `README.md` for `-T`).
  * Zero net new dependencies in `Cargo.lock`.
* **Cons / Tradeoffs**:
  * Modest gain (typically 3–8%) on warm local ext4/XFS caches where VFS inodes are already resident in RAM, with the largest wins on cold caches and remote/virtual filesystems.
  * `AT_STATX_DONT_SYNC` reads cached attributes on network mounts rather than forcing a remote flush (matching `ls` and modern `du` behavior, though theoretically slightly stale if a remote client is actively writing).
  * Must replicate the NTFS block-size cap calculation from [`tuple_from_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L56) (`stx_blksize` / `stx_blocks`) so Linux NTFS behavior stays identical.

---

## 18. Buffered `StdoutLock` (`BufWriter`) and Synthetic-Node `stat` Elimination
**Status**: Planned<br>
**Impact**: Medium (High for `-j` JSON, `-d`, or large `-n` outputs)<br>
**Primary Files**: [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs#L343-L398), [src/display.rs](file:///Users/dominicfriend/github/dust/src/display.rs#L429-L447)

### Problem
1. In [`print_output`](file:///Users/dominicfriend/github/dust/src/main.rs#L343-L398), `io::stdout().lock()` wraps Rust std's `LineWriter` (1 KiB buffer that flushes on every `\n`). Tree rendering executes a `write(1, ...)` syscall on **every single output line**, and `serde_json::to_writer(&mut out, &tree)` under `-j` executes hundreds or thousands of 1 KiB `write()` syscalls on large trees.
2. In [`get_pretty_name`](file:///Users/dominicfriend/github/dust/src/display.rs#L429-L447), when terminal colors are enabled, `fs::metadata(&node.name)` is called for every displayed row—including synthetic rows like `"(total)"`, `"(others)"`, and `--file-types` extensions (`".rs"`, `"(no extension)"`), issuing guaranteed-failing `ENOENT` syscalls (or unintended lookups if a file named `(total)` exists in `cwd`).

### Proposed Solution
1. Wrap `io::stdout().lock()` in `io::BufWriter::with_capacity(64 * 1024, io::stdout().lock())` inside [`print_output`](file:///Users/dominicfriend/github/dust/src/main.rs#L343-L398), keeping the existing `out.flush()` and `ErrorKind::BrokenPipe` handling intact.
2. Skip `fs::metadata` in [`get_pretty_name`](file:///Users/dominicfriend/github/dust/src/display.rs#L429-L447) for synthetic summary nodes (`(total)`, `(others)`, and `--file-types` mode).

### Pros & Cons
* **Pros**:
  * Collapses hundreds/thousands of `write()` syscalls into a single buffered write for typical runs and speeds up `-j` JSON serialization substantially.
  * Eliminates bogus `ENOENT` `stat` syscalls and fixes a subtle bug where a local file literally named `(total)` or `.rs` could alter summary row coloring.
  * Tiny, 100% safe stdlib-only change.
* **Cons / Tradeoffs**:
  * Allocates a single 64 KiB heap buffer during the brief output phase (negligible, freed immediately on exit).

---

## 19. 32-Byte `Node` Enum and Basename-Only `Box<OsStr>` Leaf Files
**Status**: Planned<br>
**Impact**: High (Memory Footprint & Allocator Throughput)<br>
**Primary Files**: [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs#L11-L30), [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L436-L560), [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs), [src/filter_type.rs](file:///Users/dominicfriend/github/dust/src/filter_type.rs)

### Problem
1. **Redundant parent path prefixes on leaf files**: In [`process_entry`](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L436-L560), `let path = entry.path();` allocates a full `PathBuf` (`parent + "/" + filename`, typically 70–120 bytes) for every leaf file, and [`FileNode`](file:///Users/dominicfriend/github/dust/src/node.rs#L11-L15) stores that full path in `Box<Path>`—repeating the parent directory's path string thousands of times across sibling files even though only the ~30 winning `DisplayNode`s ever need full paths rendered.
2. **Unused 24-byte `Option<(u64, u64)>` on leaf files**: Every `FileNode` reserves 24 bytes inline for `inode_device: Option<(u64, u64)>`, even on Windows (where normal files always store `None`), under `-s / --apparent-size` (where inode dedup is disabled), and for `nlink == 1` files (#20)—keeping `size_of::<Node>()` at **56 bytes**.

### Proposed Solution
1. Store only the leaf filename `Box<OsStr>` (`entry.file_name().into_boxed_os_str()`, ~12–16 bytes) on file nodes, and defer `entry.path()` in `process_entry` so full `PathBuf` joins only happen for subdirectories or when path filters (`has_any_filter`) are active.
2. Split file nodes into two variants inside [`Node`](file:///Users/dominicfriend/github/dust/src/node.rs#L27-L30):
   * `Node::File(SimpleFileNode { name: Box<OsStr>, size: u64 })` — 24-byte payload → **`size_of::<Node>() == 32` bytes** (2 `Node`s per 64-byte CPU cache line, down from 56 bytes).
   * `Node::HardlinkFile(Box<HardlinkFileNode { name: Box<OsStr>, size: u64, inode_device: (u64, u64) }>)` — 8-byte pointer inline, heap-allocated only when hard-link tracking is needed (`nlink > 1`, `-f`, `-L`, or multi-root walks).
3. Reconstruct `parent_dir.join(leaf_name)` in [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs) **only** for the ~30–100 selected `DisplayNode`s.

### Pros & Cons
* **Pros**:
  * Cuts total per-file memory from ~128 bytes (`56B Node + ~72B full path`) down to **~44 bytes** (`32B Node + ~12B basename`)—nearly a **3x memory footprint reduction** (~84 MB saved per million files).
  * Eliminates 1–2 heap allocations per file (`entry.path()` + `into_boxed_path()` shrink) on default walks, reducing `mimalloc` traffic and improving cache locality during `clean_inodes_in_place` and `BinaryHeap` selection.
* **Cons / Tradeoffs**:
  * `Node::name()` can no longer return `&Path` containing the full path for `Node::File`; callers that need full paths (`filter.rs`) must pair child nodes with their parent `&Path` (via a lightweight `HeapEntry<'a> { node: &'a Node, parent: Option<&'a Path> }` in `BinaryHeap`).
  * Under Unix `--filecount` (`-f`), where `d_ino` is used without calling `stat` (so `st_nlink` is unknown), files take the `Node::HardlinkFile(Box<...>)` branch, adding one small 40-byte `mimalloc` allocation per file in exchange for skipping the `stat` syscall.

---

## 20. `st_nlink == 1` Hard-Link Bypass and Conditional Child Sorting
**Status**: Planned<br>
**Impact**: High (Memory Footprint & Post-Walk Single-Threaded CPU)<br>
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L85-L182), [src/platform.rs](file:///Users/dominicfriend/github/dust/src/platform.rs#L56), [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs)

### Problem
After the parallel walk finishes, [`clean_inodes_in_place`](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L151-L182) runs **single-threaded** across the entire tree:
1. It inserts **every** file's `(ino, dev)` into `inodes: FxHashSet<(u64, u64)>`—even though >99.9% of regular files on Unix have `st_nlink == 1` and cannot possibly have another hard link in a single-root, non-dereferencing (`!follow_links`) walk. On a 1M-file scan, `inodes` grows to ~35 MB and performs 1M single-threaded hash table insertions.
2. It unconditionally sorts every directory's `children` slice via `children.sort_by(sort_by_inode)` ($O(K \log K)$) to make hard-link tie-breaking deterministic, even when none of the children are directories or hard-linked files.

### Proposed Solution
1. Precompute `single_root_no_follow = !follow_links && simplified_dirs.len() == 1` on `WalkData`.
2. In Unix [`tuple_from_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L56), when `use_apparent_size` is true OR (`single_root_no_follow` is true and `md.is_file()` and `md.nlink() == 1`), return `inode_device = None` (allowing #19 to use the 32-byte `Node::File(SimpleFileNode)`).
3. In [`clean_inodes_in_place`](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L151-L182), only sort/dedup when a directory contains subdirectories or entries with `inode_device().is_some()`; for pure single-link leaf directories (or when `use_apparent_size` is active), compute the size sum/max in a single linear pass without sorting or hashing.

### Pros & Cons
* **Pros**:
  * Eliminates ~99% of `FxHashSet<(u64, u64)>` memory (~35 MB saved per 1M files) and ~99% of single-threaded `"Preparing"` phase hash insertions and `sort_by` calls.
  * 100% mathematically exact on POSIX filesystems when `!follow_links && simplified_dirs.len() == 1`, because without symlink traversal or multiple potentially-aliased root paths, a regular file with `st_nlink == 1` has a unique directory entry.
* **Cons / Tradeoffs**:
  * Multi-root invocations (`dust dir1 dir2`, where one root could be a symlink into the other) and `-L` (`follow_links`) must conservatively keep `inode_device = Some((ino, dev))` for all files so cross-root / symlinked duplicates are still deduplicated.
  * Unusual filesystems that report `st_nlink == 1` for hard-linked files (none on standard Linux/macOS filesystems; synthetic FUSE filesystems occasionally report `1`) would not deduplicate those synthetic links—matching standard `find`/`du` assumptions.

---

## 21. Pointer-Identity `allowed_nodes`, Single-Pass Tree Indent, and Zero-Regex `convert_min_size`
**Status**: Planned<br>
**Impact**: Low–Medium<br>
**Primary Files**: [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs#L67-L158), [src/display.rs](file:///Users/dominicfriend/github/dust/src/display.rs#L226-L282), [src/config.rs](file:///Users/dominicfriend/github/dust/src/config.rs#L248-L278)

### Problem
1. [`fill_remaining_lines`](file:///Users/dominicfriend/github/dust/src/filter.rs#L67-L97) stores selected nodes in `FxHashMap<&Path, &Node>`, hashing variable-length path byte slices and comparing full path strings on lookup in `recursive_rebuilder` (especially noticeable under `-j` or `-d`, where `number_of_lines == usize::MAX` inserts the entire tree into `allowed_nodes`). Under `-F / --only-file`, `flat_rebuilder` doesn't even perform key lookups—it only iterates `.into_values()`.
2. [`clean_indentation_string`](file:///Users/dominicfriend/github/dust/src/display.rs#L267-L282) executes **9 sequential `String::replace` calls** per rendered node (allocating up to 9 intermediate heap `String`s per row) just to turn the parent's connector glyph (`┌─┴`, `├─┬`, `└─┬`, etc.) into `"  "` or `"│ "`.
3. [`convert_min_size`](file:///Users/dominicfriend/github/dust/src/config.rs#L248-L278) compiles `Regex::new(r"^([0-9]+)(\w*)$")` from scratch at startup just to split leading ASCII digits from a unit suffix.

### Proposed Solution
1. In [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs), key `allowed_nodes` by node memory address (`node as *const Node as usize`) in `FxHashSet<usize>` for `recursive_rebuilder`, and push directly into a `Vec` when `display_data.only_file` (`-F`) is true.
2. In [`display_node`](file:///Users/dominicfriend/github/dust/src/display.rs#L226-L265), compute child indentation directly in $O(1)$ (`format!("{}{}", draw_data.indent, if is_last { "   " } else { "│  " })` adjusted to exact existing column widths) instead of running 9 `String::replace` passes.
3. In [`convert_min_size`](file:///Users/dominicfriend/github/dust/src/config.rs#L248-L278), split at the first non-ASCII-digit byte and validate `letters.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')` with zero regex compilation.

### Pros & Cons
* **Pros**:
  * Speeds up `-j` (JSON) and `-d` (depth) tree reconstruction by replacing O(path_len) hashing + byte equality with 1-cycle `usize` pointer hashing, and removes hash table overhead completely for `-F`.
  * Eliminates up to 9 string allocations per rendered line and removes startup regex compilation overhead when `-z` / `min-size` is used.
* **Cons / Tradeoffs**:
  * Pointer-address hashing relies on `Node`s not moving in memory between `fill_remaining_lines` and `recursive_rebuilder`—which is already statically guaranteed by Rust's borrow checker (`&'a Node` lifetime).
  * Must verify Unicode `\w` vs ASCII unit characters in `convert_min_size` (`get_number_format` only accepts ASCII units `b`/`k`/`m`/`g`/`t`/`p`/`i`/`s`, so non-ASCII letters still cleanly return `None` and print `"Ignoring invalid min-size"`).

---

## 22. Replace `config-file` (`toml 0.5`) with Modern `toml` Crate
**Status**: Planned<br>
**Impact**: Low–Medium (Compile Time, Binary Cleanliness & Startup Config Parsing)<br>
**Primary Files**: [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml#L38), [src/config.rs](file:///Users/dominicfriend/github/dust/src/config.rs#L288-L322)

### Problem
`dust` depends on `config-file = "0.2"` (`v0.2.3`), a stagnant wrapper crate locked to legacy `toml v0.5.11` and `thiserror v1.0.69`—which pulls in a duplicate `syn v2.0.119` alongside `syn v3.0.10` in `Cargo.lock`. Only `config-file`'s default TOML feature is enabled (`~/.dust.toml` and `config.toml`).

### Proposed Solution
Replace `config-file = "0.2"` in [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml#L38) with `toml = { version = "1", default-features = false, features = ["parse", "serde", "std"] }` (or `0.9`/`1.x`), and parse config files in [`get_config`](file:///Users/dominicfriend/github/dust/src/config.rs#L288-L322) via `fs::read_to_string(&path)` + `toml::from_str::<Config>(&contents)`.

### Pros & Cons
* **Pros**:
  * Removes `config-file`, `thiserror`, `thiserror-impl`, and the duplicate `syn v2` proc-macro dependency tree, speeding up clean builds.
  * Upgrades from legacy `toml 0.5` to the modern, faster TOML v1.0/v1.1 parser with better syntax diagnostics on malformed user configs.
* **Cons / Tradeoffs**:
  * `config-file` technically advertised multi-format traits if extra features were enabled (though `dust` never enabled YAML/JSON/XML features in `Cargo.toml`, so runtime format support is unchanged; TOML 1.0 is slightly stricter on certain invalid TOML 0.4 constructs).

---

## 23. Third-Party Crate Ecosystem Evaluation (Reference)
**Status**: Evaluated (2026-11-28)<br>
**Impact**: Architectural Reference

### 1. Global Memory Allocators (`mimalloc` vs `mimalloc3` / `tikv-jemallocator` / `snmalloc-rs`)
* **Current**: `mimalloc = { version = "0.1.52", default-features = false }` (`libmimalloc-sys v0.1.49`), which **already compiles `mimalloc v3` by default** (`v2` is opt-in).
* **Pros of keeping `mimalloc 0.1.52`**: Lowest multi-threaded small-allocation latency for Rayon tree building, eager OS page purging (low peak RSS), and seamless C-only (`cc`) cross-compilation to `x86_64-unknown-linux-gnu` and Windows.
* **Cons of alternatives**:
  * `tikv-jemallocator`: Designed for long-lived servers; retains dirty pages lazily (increasing short-lived CLI RSS) and does not support Windows MSVC/GNU uniformly.
  * `snmalloc-rs`: Requires `cmake` and a C++ toolchain, complicating cross-compilation (`x86_64-unknown-linux-gnu` and CI targets) for marginal difference on `dust`'s workload.

### 2. Hash Functions (`rustc-hash` vs `foldhash` / `rapidhash` / `ahash`)
* **Current**: `rustc-hash = "2"` (`FxHashSet` / `FxHashMap`).
* **Pros of keeping `rustc-hash`**: Once #19/#20/#21 are applied, hot hash tables key almost exclusively on 64-bit integers (`usize` node pointers and `(u64, u64)` inode/dev pairs), where `FxHash`'s single multiply-rotate step is 1–2 CPU cycles faster than folded-multiply hashers and carries zero per-map seed state.
* **Pros & Cons of `foldhash` (`0.2`) / `rapidhash` (`4.5`)**:
  * *Pros*: Superior avalanche/SMHasher3 statistical quality, preventing clustering if a filesystem produces pathologically strided inode numbers (e.g., multiples of large powers of two), and faster than `FxHash` on long byte slices (`PathBuf` keys in `ignore_directories`).
  * *Cons*: Adds a new dependency and ~1–2 extra instructions on 64-bit integer keys; `ahash` relies on hardware AES instructions for peak speed and enlarges `HashMap` structs with per-instance random seeds.

### 3. Parallel Directory Walkers (`jwalk` / `ignore` vs Custom `rayon::scope` Engine)
* **Current**: Custom lock-minimal `rayon::scope` + `PendingDir` walker in [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs).
* **Pros of keeping custom walker**: Purpose-built for `dust`—supports `PAR_ITER_THRESHOLD = 128`, batched atomic progress updates, `OnceLock` per-dir cached metadata, Unix `-f` zero-stat `d_ino` synthesis, and direct integration with macOS `getattrlistbulk` (#16), Linux `statx` (#17), and 32-byte `SimpleFileNode` (#19).
* **Cons of `jwalk` / `ignore`**: Both materialize general-purpose `DirEntry` structs with full paths and cannot bypass `stat` in `--filecount` mode or construct compact `Node` variants directly from bulk kernel buffers without extra allocations and copies.

