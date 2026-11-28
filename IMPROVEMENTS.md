# Performance Improvement Opportunities

This document outlines identified performance, memory, and concurrency optimization opportunities for `dust`.

---

## 1. Eliminate Redundant Syscalls and PathBuf Allocations in Directory Traversal
**Status**: Implemented (2026-10-15)  
**Impact**: High  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), [src/utils.rs](file:///Users/dominicfriend/github/dust/src/utils.rs)

### Problem
* **Repeated `entry.path()` allocations**: In [ignore_file](file:///Users/dominicfriend/github/dust/src/dir_walker.rs) and [process_entry](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), `entry.path()` was called multiple times per directory entry. Each call allocated a new `PathBuf` heap buffer.
* **Redundant `stat` syscalls via `entry.path().is_file()`**: Triggered an `lstat`/`stat` syscall for every file when filters were active, even though `entry.file_type()` was already queried.
* **Synchronous `std::fs::canonicalize` on leaf paths**: Checking if a path was inside an absolute ignored directory called `std::fs::canonicalize(path)` on every file entry, causing multiple `realpath` syscalls resolving every symlink to root.
* **Late hidden file filtering**: Checked `is_dot_file && walk_data.ignore_hidden` at the end after performing path allocations, filesystem queries, metadata reads, and regex evaluations.

### Implementation (2026-10-15)
1. Moved `is_dot_file && walk_data.ignore_hidden` to the start of entry processing so hidden entries are rejected immediately without path allocation.
2. Allocated `entry.path()` once per entry, passing `&Path` references throughout filtering checks and moving the buffer directly into child tasks or node builders.
3. Replaced `entry.path().is_file()` with `file_type.is_file()` using the already-fetched `FileType`.
4. Resolved ignore directories at startup and performed path prefix checks in memory without canonicalizing every leaf file.

---

## 2. Adjust Parallel Scheduling Granularity for Small Directories
**Status**: Implemented (2026-10-15)  
**Impact**: High  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs)

### Problem
Inside `walk_dir`, child entries were always processed via `into_par_iter()`. Because directory subtrees were already spawned into the Rayon thread pool (`scope.spawn`), splitting `Vec` slices of only 1–20 files into parallel iterator tasks caused significant thread-coordination and work-stealing overhead that exceeded the work done.

### Implementation (2026-10-15)
Introduced `PAR_ITER_THRESHOLD = 128`:
* Directories with fewer than 128 entries are processed sequentially using `.into_iter()`.
* Reserved `.into_par_iter()` for large flat directories.

---

## 3. In-Place Tree Cleaning and Inode Deduplication
**Status**: Implemented (2026-10-15)  
**Impact**: Medium–High  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs)

### Problem
* `clean_inodes` ran sequentially on a single thread after the parallel walk completed.
* It completely reallocated the entire tree by building a new `Vec<Node>` and new `Node` instances for every node:
  ```rust
  let new_children: Vec<_> = tmp
      .into_iter()
      .filter_map(|c| clean_inodes(c, inodes, walk_data))
      .collect();
  ```
* It sorted every directory's children by inode via `tmp.sort_by(sort_by_inode)`.

### Implementation (2026-10-15)
1. Implemented `clean_inodes_in_place(&mut Node, ...)` mutating existing child lists in place using `children.sort_by(sort_by_inode)` and `children.retain_mut(...)`.
2. Eliminated thousands of duplicate vector reallocations and node clones throughout the tree.

---

## 4. Reduce Memory Footprint of the Node Struct
**Status**: Implemented (2026-10-15)  
**Impact**: Medium–High  
**Primary Files**: [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs)

### Problem
`Node` was defined as an 88-byte struct where 80–90% of nodes (leaf files) carried empty `children: Vec<Node>` (24 unused bytes per file) and unused depth fields (8 bytes).

### Implementation (2026-10-15)
1. Split `Node` into `Node::File(FileNode)` and `Node::Dir(Box<DirNode>)`:
   - `FileNode` stores only `name`, `size`, and `inode_device` (56 bytes).
   - `DirNode` stores `children` and `depth` in a heap box.
   - Reduced `Node` struct size from 88 bytes to 64 bytes (-27% memory reduction across all nodes).
2. Added in-memory `is_file()` and `is_dir()` methods to `Node`, eliminating filesystem `stat` syscalls in [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs) and [src/filter_type.rs](file:///Users/dominicfriend/github/dust/src/filter_type.rs).

---

## 5. Remove Recursive Subtree Comparison in Node::cmp
**Status**: Implemented (2026-10-15)  
**Impact**: Medium  
**Primary Files**: [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs)

### Problem
The `Ord` implementation on `Node` compared `self.children.cmp(&other.children)`, triggering full recursive tree traversals when comparing identical size/path nodes in `BinaryHeap<&Node>`.

### Implementation (2026-10-15)
Removed `.then_with(|| self.children.cmp(&other.children))` from `Node::cmp` and `PartialEq`. Comparison now checks only `size` and `name`.

---

## 6. Batch Atomic Progress Counters to Reduce Cache Contention
**Status**: Implemented (2026-10-15)  
**Impact**: Medium  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), [src/progress.rs](file:///Users/dominicfriend/github/dust/src/progress.rs)

### Problem
Every processed file across all Rayon threads performed atomic `fetch_add` updates on `num_files` and `total_file_size`, causing cache line bouncing across CPU cores on multi-core systems.

### Implementation (2026-10-15)
Removed individual `fetch_add` updates from `process_entry`. File counts and sizes are accumulated locally per directory in `walk_dir` and applied in a single batched `fetch_add` per directory.

---

## 7. Fast Regex Evaluation Using RegexSet
**Status**: Implemented (2026-10-15)  
**Impact**: Low–Medium  
**Primary Files**: [src/utils.rs](file:///Users/dominicfriend/github/dust/src/utils.rs), [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs)

### Problem
`is_filtered_out_due_to_regex` evaluated multiple regex patterns sequentially with `.iter().all(...)` and called `dir.as_os_str().to_string_lossy()`, incurring allocation overhead.

### Implementation (2026-10-15)
1. Compiled filter and invert-filter patterns into `regex::RegexSet` at startup for single-pass DFA evaluation.
2. Evaluated `RegexSet` against `dir.to_str()` directly for valid UTF-8 paths, bypassing `to_string_lossy()` allocations.

---

## 8. Adopt an Optimized Global Memory Allocator
**Status**: Implemented (2026-10-15)  
**Impact**: High Payoff, Low Effort  
**Primary Files**: [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml), [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs), [.cargo/config.toml](file:///Users/dominicfriend/github/dust/.cargo/config.toml)

### Problem
The standard system memory allocator suffered from lock contention and heap fragmentation under heavy multi-threaded allocation and deallocation across Rayon workers.

### Implementation (2026-10-15)
1. Configured `mimalloc` as the global allocator via `#[global_allocator] static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;`.
2. Added [.cargo/config.toml](file:///Users/dominicfriend/github/dust/.cargo/config.toml) target configuration to support cross-compiling to `x86_64-unknown-linux-gnu`.

---

## 9. Leverage DirEntry::metadata() and Eliminate Duplicate Stat Syscalls
**Status**: Implemented (2026-11-27)<br>
**Impact**: High<br>
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), [src/platform.rs](file:///Users/dominicfriend/github/dust/src/platform.rs), [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs)

### Problem
1. In [process_entry](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L436-L560), the walker has access to `entry: &DirEntry`. For leaf files, it previously passed `None` into [build_node](file:///Users/dominicfriend/github/dust/src/node.rs#L133-L153), which called `get_metadata(&dir, ...)` and triggered `path.symlink_metadata()`.
   * **Windows**: Rust std’s `entry.metadata()` executes **zero system calls** because the metadata (`WIN32_FIND_DATAW`) is already cached in memory during directory iteration. Calling `path.symlink_metadata()` triggers a redundant `GetFileAttributesExW` syscall for every file.
   * **Unix**: `entry.metadata()` uses `fstatat(dirfd, filename, AT_SYMLINK_NOFOLLOW)` relative to the parent directory descriptor, eliminating full-path ancestor traversal in the kernel VFS dentry cache.
2. When filters like `--filter-modified-time`, `--filter-accessed-time`, or `--limit-filesystem` were active, [ignore_file](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L245-L314) previously called `get_metadata(path, ...)`, and then [build_node](file:///Users/dominicfriend/github/dust/src/node.rs#L133-L153) called `get_metadata` a *second time* for the same entry, doubling filesystem operations per file.

### Implementation (2026-11-27)
1. **Per-directory stat caching (via upstream `v1.2.8` sync)**: `walk_dir` stats each directory once, extracts `MetadataTuple` via [`tuple_from_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L56) into `PendingDir::cached_metadata` (`OnceLock<Option<MetadataTuple>>`), and passes it to `build_node` in `finalize_chain`.
2. **Single-stat filter threading (via upstream `v1.2.8` sync)**: `process_entry` checks `filter_needs_metadata(walk_data)` and threads a single pre-fetched `MetadataTuple` through `ignore_file` and `build_node` when `-x` / `-M` / `-A` / `-y` filters are active.
3. **Zero-stat Unix `--filecount` (`-f`) fast path (via upstream `v1.2.8` sync)**: When `-f` is active without `-L` or metadata filters, `process_entry` synthesizes `(entry.ino(), parent_dev)` using `DirEntry::ino()` and the parent directory's cached `dev` without calling `stat`.
4. **`DirEntry::metadata()` for leaf files**: Added [`get_entry_metadata`](file:///Users/dominicfriend/github/dust/src/platform.rs#L39) in [src/platform.rs](file:///Users/dominicfriend/github/dust/src/platform.rs) (using `entry.metadata()` + `tuple_from_metadata` when `follow_links` is false, falling back to `get_metadata` for followed symlinks or Windows sparse/reparse entries) and wired [process_entry](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L436-L560) to use it for both filter-prefetch and default leaf-file node construction.

---

## 10. Fast-Path Bypass & FxHashSet for Ignored Directories
**Status**: Implemented (2026-11-27)<br>
**Impact**: Medium<br>
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs)

### Problem
* [ignore_file](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L245-L314) was called for every entry, and `is_ignored_path` probed `walk_data.ignore_directories` (`std::collections::HashSet<PathBuf>`) even when `-X / --ignore-directory` was not passed, computing SipHash over leaf paths.

### Implementation (2026-11-27)
1. **Filter fast-path bypass (via upstream `v1.2.8` sync)**: Precomputed `WalkData::has_any_filter` in [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs) so `process_entry` skips `ignore_file` entirely on default walks, and guarded `is_ignored_path` with `if !walk_data.ignore_directories.is_empty()`.
2. **`FxHashSet` for ignored directories**: Converted `WalkData::ignore_directories` in [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L39) and `ignored_full_path` in [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs#L216) from `std::collections::HashSet<PathBuf>` to `FxHashSet<PathBuf>` to avoid SipHash overhead when `-X` / `ignore-directory` is active.

---

## 11. Eliminate Redundant Regex Evaluation in node_from_tuple / build_node
**Status**: Implemented (2026-11-27)<br>
**Impact**: Low–Medium<br>
**Primary Files**: [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs#L155-L216)

### Problem
[process_entry](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L436-L560) already checks `is_filtered_out_due_to_regex`, `is_filtered_out_due_to_invert_regex`, and file-time filters in [ignore_file](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L245-L314). Any file that fails filtering is discarded before calling [build_node](file:///Users/dominicfriend/github/dust/src/node.rs#L133-L153). Inside [node_from_tuple](file:///Users/dominicfriend/github/dust/src/node.rs#L155-L216) (called by `build_node`), those filters were re-evaluated redundantly for leaf files.

### Implementation (2026-11-27)
Guarded regex, invert-regex, `by_filecount`, and file-time filter checks inside [`node_from_tuple`](file:///Users/dominicfriend/github/dust/src/node.rs#L155-L216) with `!is_file`, skipping redundant filter evaluation for leaf files while preserving size-zeroing checks for directories (`is_file == false`).

---

## 12. Adopt FxHashMap in the Display Filtering Pipeline
**Status**: Implemented (2026-11-27)<br>
**Impact**: Low–Medium<br>
**Primary Files**: [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs)

### Problem
[fill_remaining_lines](file:///Users/dominicfriend/github/dust/src/filter.rs#L67-L97) collected top-ranked nodes into `allowed_nodes: HashMap<&Path, &Node>`. As nodes were inserted and queried during tree rebuilding, standard SipHash was computed on `&Path` keys.

### Implementation (2026-11-27)
Switched `allowed_nodes` in [`fill_remaining_lines`](file:///Users/dominicfriend/github/dust/src/filter.rs#L67-L97), [`recursive_rebuilder`](file:///Users/dominicfriend/github/dust/src/filter.rs#L136), and [`flat_rebuilder`](file:///Users/dominicfriend/github/dust/src/filter.rs#L148) from `std::collections::HashMap` to `rustc_hash::FxHashMap<&Path, &Node>`.

---

## 13. Memory Footprint Reduction via Box<Path> for Leaf Nodes
**Status**: Implemented (2026-11-27)<br>
**Impact**: Medium<br>
**Primary Files**: [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs), [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs)

### Problem
[FileNode](file:///Users/dominicfriend/github/dust/src/node.rs#L11-L15) previously stored `name: PathBuf` (24 bytes: pointer, capacity, length). In large filesystems with millions of files, the unused capacity in `PathBuf` buffers consumed memory and increased allocator fragmentation.

### Implementation (2026-11-27)
1. Changed [`FileNode::name`](file:///Users/dominicfriend/github/dust/src/node.rs#L11-L15) from `PathBuf` to `Box<Path>` (reducing `FileNode` from 56 bytes to 48 bytes and `Node` from 64 bytes to 56 bytes on 64-bit targets, verified by [`test_compact_node_sizes`](file:///Users/dominicfriend/github/dust/src/node.rs#L244)).
2. Replaced `Node::name_mut()` with [`Node::set_name`](file:///Users/dominicfriend/github/dust/src/node.rs#L42-L47) and updated `handle_duplicate_top_level_names` in [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs#L203).

---

## 14. Abort on Panic in Release Profile
**Status**: Implemented (2026-11-27)<br>
**Impact**: Low–Medium<br>
**Primary Files**: [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml#L23-L27)

### Problem
Default unwinding landing pads added binary bloat and instruction-cache overhead in CLI tools where errors are handled via `Result` and fatal bugs can terminate immediately.

### Implementation (2026-11-27)
Added `panic = "abort"` to `[profile.release]` in [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml#L23-L27), reducing stripped release binary size from `2.4M` to `2.1M` on macOS ARM64 (`target/release/dust`) and from `2.9M` to `2.7M` on Linux x86_64 (`target/x86_64-unknown-linux-gnu/release/dust`).

---

## 15. Regular Dependency Maintenance
**Status**: Implemented (2026-10-15)  
**Impact**: Maintenance / Security / Performance  
**Primary Files**: [Cargo.lock](file:///Users/dominicfriend/github/dust/Cargo.lock)

### Implementation (2026-10-15)
Ran `cargo update` and verified that all 26 updated minor/patch dependencies (`clap`, `clap_complete`, `rustc-hash`, `rustix`, `libc`, `crossbeam`, `serde_json`, `syn`, etc.) build cleanly and pass the full test suite across both host and `x86_64-unknown-linux-gnu` targets.

### Implementation (2026-11-27, via upstream `v1.2.8` sync)
Synced with `upstream/master` (`v1.2.8`): removed unused `sysinfo`, updated [Cargo.lock](file:///Users/dominicfriend/github/dust/Cargo.lock) to upstream `v1.2.8` crate versions plus `mimalloc v0.1.52`, and verified the full test suite and builds across both host and `x86_64-unknown-linux-gnu` targets.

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

