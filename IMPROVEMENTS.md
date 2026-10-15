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
