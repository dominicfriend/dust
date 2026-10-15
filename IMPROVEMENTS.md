# Performance Improvement Opportunities

This document outlines identified performance, memory, and concurrency optimization opportunities for `dust`.

---

## 1. Eliminate Redundant Syscalls and PathBuf Allocations in Directory Traversal
**Impact**: High  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs), [src/utils.rs](file:///Users/dominicfriend/github/dust/src/utils.rs)

### Problem
* **Repeated `entry.path()` allocations**: In [ignore_file](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L211-L264) and [process_entry](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L352-L399), `entry.path()` is called multiple times per directory entry. Each call allocates a new `PathBuf` heap buffer.
* **Redundant `stat` syscalls via `entry.path().is_file()`**: Lines [250](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L250) and [257](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L257) call `entry.path().is_file()`, triggering an `lstat`/`stat` syscall for every file when filters are active. However, `entry.file_type()` (which reads `d_type` directly from directory entries without a syscall on modern filesystems) is already queried earlier.
* **Synchronous `std::fs::canonicalize` on leaf paths**: In [is_ignored_path](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L191-L209), checking if a path is inside an absolute ignored directory calls `std::fs::canonicalize(path)` on every file entry. This triggers multiple `realpath` syscalls resolving every symlink to root.
* **Late hidden file filtering**: [ignore_file](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L263) checks `is_dot_file && walk_data.ignore_hidden` at the very end of the function after performing path allocations, filesystem queries, metadata reads, and regex evaluations.

### Proposed Solutions
1. Move `walk_data.ignore_hidden && is_dot_file` to the top of [ignore_file](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L211) so hidden entries are rejected immediately.
2. Call `entry.path()` once per entry, passing `&Path` references throughout filtering checks.
3. Replace `entry.path().is_file()` with `file_type.is_file()` using the already-fetched `FileType`.
4. Canonicalize only the configured ignore directories at startup, and perform path prefix checks without canonicalizing every leaf file.

---

## 2. Adjust Parallel Scheduling Granularity for Small Directories
**Impact**: High  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L323-L333)

### Problem
Inside `walk_dir`, child entries are processed via:
```rust
let file_nodes: Vec<Node> = collected
    .into_par_iter()
    .filter_map(|r| match r { ... })
    .collect();
```
Because directory subtrees are already spawned into the Rayon thread pool (`scope.spawn`), splitting `Vec` slices of only 1–20 files into parallel iterator tasks causes significant thread-coordination and work-stealing overhead that exceeds the work done.

### Proposed Solutions
Introduce a size threshold before invoking Rayon's parallel iterator:
* For directories with fewer than 128–256 items, process entries sequentially using `.into_iter()`.
* Reserve `.into_par_iter()` for large flat directories.

---

## 3. In-Place Tree Cleaning and Inode Deduplication
**Impact**: Medium–High  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L134-L170)

### Problem
* [clean_inodes](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L134) runs sequentially on a single thread after the parallel walk completes.
* It completely reallocates the entire tree by building a new `Vec<Node>` and new `Node` instances for every node:
  ```rust
  let new_children: Vec<_> = tmp
      .into_iter()
      .filter_map(|c| clean_inodes(c, inodes, walk_data))
      .collect();
  ```
* It sorts every directory's children by inode via `tmp.sort_by(sort_by_inode)`.

### Proposed Solutions
1. Mutate the existing tree in place using `children.retain_mut(...)` or `drain` to eliminate thousands of duplicate allocations and string clones.
2. Parallelize subtree cleanup across top-level roots or subdirectories.

---

## 4. Reduce Memory Footprint of the Node Struct
**Impact**: Medium–High  
**Primary Files**: [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs#L10-L17)

### Problem
[Node](file:///Users/dominicfriend/github/dust/src/node.rs#L11-L17) is currently defined as:
```rust
pub struct Node {
    pub name: PathBuf,
    pub size: u64,
    pub children: Vec<Node>,
    pub inode_device: Option<(u64, u64)>,
    pub depth: usize,
}
```
* On 64-bit platforms, every `Node` takes **88 bytes** plus heap storage for `name: PathBuf`.
* In typical directory structures, 80–90% of nodes are leaf files that have an empty `children: Vec<Node>` (24 unused bytes per file) and do not need depth fields.
* On large directory trees with millions of files, this consumes hundreds of megabytes of RAM.

### Proposed Solutions
1. Distinguish between directories and leaf files using an enum (e.g. `Node::File` vs `Node::Dir`) or a flattened representation.
2. Store relative path components (`OsString` / `Box<Path>`) rather than full paths at each leaf, computing full paths only when rendering.

---

## 5. Remove Recursive Subtree Comparison in Node::cmp
**Impact**: Medium  
**Primary Files**: [src/node.rs](file:///Users/dominicfriend/github/dust/src/node.rs#L99-L106)

### Problem
The `Ord` implementation on `Node` is:
```rust
impl Ord for Node {
    fn cmp(&self, other: &Self) -> Ordering {
        self.size
            .cmp(&other.size)
            .then_with(|| self.name.cmp(&other.name))
            .then_with(|| self.children.cmp(&other.children))
    }
}
```
If two nodes have identical sizes and paths, `self.children.cmp(&other.children)` triggers a full recursive traversal comparing every descendant. Since paths in `dust` are distinct filesystem paths, comparing `children` is redundant and can cause latency spikes when operating on `BinaryHeap<&Node>` in [src/filter.rs](file:///Users/dominicfriend/github/dust/src/filter.rs).

### Proposed Solutions
Drop `.then_with(|| self.children.cmp(&other.children))` from `Node::cmp`.

---

## 6. Batch Atomic Progress Counters to Reduce Cache Contention
**Impact**: Medium  
**Primary Files**: [src/dir_walker.rs](file:///Users/dominicfriend/github/dust/src/dir_walker.rs#L393-L398), [src/progress.rs](file:///Users/dominicfriend/github/dust/src/progress.rs)

### Problem
```rust
let prog_data = &walk_data.progress_data;
prog_data.num_files.fetch_add(1, ORDERING);
if let Some(ref n) = node {
    prog_data.total_file_size.fetch_add(n.size, ORDERING);
}
```
Every processed file across all Rayon threads performs atomic `fetch_add` updates on the same shared memory locations. On high-core CPUs, this causes frequent cache line invalidations (false sharing and cross-core bus traffic).

### Proposed Solutions
Accumulate file counts and size updates in thread-local batches (e.g., once per directory or every 256 files) before applying them with a single `fetch_add`.

---

## 7. Fast Regex Evaluation Using RegexSet
**Impact**: Low–Medium  
**Primary Files**: [src/utils.rs](file:///Users/dominicfriend/github/dust/src/utils.rs#L81-L89)

### Problem
[is_filtered_out_due_to_regex](file:///Users/dominicfriend/github/dust/src/utils.rs#L81) evaluates multiple regex patterns sequentially with `.iter().all(...)`. If the user passes multiple regexes (e.g. via `-I` ignore files), this checks patterns linearly per file. In addition, `dir.as_os_str().to_string_lossy()` incurs allocation overhead.

### Proposed Solutions
1. Compile filter patterns into a `regex::RegexSet` to test all patterns in a single DFA pass.
2. Use `dir.to_str()` directly for valid UTF-8 paths to avoid `to_string_lossy()` allocations.

---

## 8. Adopt an Optimized Global Memory Allocator
**Impact**: High Payoff, Low Effort  
**Primary Files**: [Cargo.toml](file:///Users/dominicfriend/github/dust/Cargo.toml), [src/main.rs](file:///Users/dominicfriend/github/dust/src/main.rs)

### Problem
`dust` currently uses the standard operating system memory allocator. Under heavy multi-threaded allocation and deallocation across Rayon workers, default platform allocators (especially glibc `malloc`) suffer from thread lock contention and fragmentation.

### Proposed Solutions
Configure `mimalloc` or `tikv-jemallocator` as the global allocator:
```rust
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;
```
For multithreaded CLI tools traversing filesystems, this typically yields an immediate 10%–25% throughput improvement with zero logic changes.
