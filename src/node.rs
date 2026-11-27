use crate::dir_walker::WalkData;
use crate::platform::{MetadataTuple, get_metadata};
use crate::utils::is_filtered_out_due_to_file_time;
use crate::utils::is_filtered_out_due_to_invert_regex;
use crate::utils::is_filtered_out_due_to_regex;

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct FileNode {
    pub name: Box<Path>,
    pub size: u64,
    pub inode_device: Option<(u64, u64)>,
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub struct DirNode {
    pub name: PathBuf,
    pub size: u64,
    pub children: Vec<Node>,
    pub inode_device: Option<(u64, u64)>,
    pub depth: usize,
}

#[derive(Debug, Eq, Clone)]
pub enum Node {
    File(FileNode),
    Dir(Box<DirNode>),
}

impl Node {
    #[inline]
    pub fn name(&self) -> &Path {
        match self {
            Node::File(f) => &f.name,
            Node::Dir(d) => &d.name,
        }
    }

    #[inline]
    pub fn set_name(&mut self, name: PathBuf) {
        match self {
            Node::File(f) => f.name = name.into_boxed_path(),
            Node::Dir(d) => d.name = name,
        }
    }

    #[inline]
    pub fn size(&self) -> u64 {
        match self {
            Node::File(f) => f.size,
            Node::Dir(d) => d.size,
        }
    }

    #[inline]
    pub fn set_size(&mut self, size: u64) {
        match self {
            Node::File(f) => f.size = size,
            Node::Dir(d) => d.size = size,
        }
    }

    #[inline]
    pub fn children(&self) -> &[Node] {
        match self {
            Node::File(_) => &[],
            Node::Dir(d) => &d.children,
        }
    }

    #[inline]
    pub fn children_mut(&mut self) -> Option<&mut Vec<Node>> {
        match self {
            Node::File(_) => None,
            Node::Dir(d) => Some(&mut d.children),
        }
    }

    #[inline]
    pub fn inode_device(&self) -> Option<(u64, u64)> {
        match self {
            Node::File(f) => f.inode_device,
            Node::Dir(d) => d.inode_device,
        }
    }

    #[inline]
    pub fn depth(&self) -> usize {
        match self {
            Node::File(_) => 0,
            Node::Dir(d) => d.depth,
        }
    }

    #[inline]
    pub fn is_file(&self) -> bool {
        matches!(self, Node::File(_))
    }

    #[inline]
    pub fn is_dir(&self) -> bool {
        matches!(self, Node::Dir(_))
    }
}

#[derive(Debug, PartialEq)]
pub enum FileTime {
    Modified,
    Accessed,
    Changed,
}

impl From<crate::cli::FileTime> for FileTime {
    fn from(time: crate::cli::FileTime) -> Self {
        match time {
            crate::cli::FileTime::Modified => Self::Modified,
            crate::cli::FileTime::Accessed => Self::Accessed,
            crate::cli::FileTime::Changed => Self::Changed,
        }
    }
}

/// Build a Node for a directory or file.
///
/// If `cached` is `Some`, reuse the already-extracted metadata tuple to
/// avoid a stat. `walk_dir` stats each directory once at entry and threads
/// the result through here via `finalize_chain`; `process_entry` extracts
/// leaf file metadata via `DirEntry::metadata()` (or the Unix `--filecount`
/// `d_ino` fast path) and passes it in as `Some`.
#[allow(clippy::too_many_arguments)]
pub fn build_node(
    dir: PathBuf,
    children: Vec<Node>,
    cached: Option<MetadataTuple>,
    is_symlink: bool,
    is_file: bool,
    depth: usize,
    walk_data: &WalkData,
) -> Option<Node> {
    let data = match cached {
        Some(t) => t,
        None => get_metadata(
            &dir,
            walk_data.use_apparent_size,
            walk_data.follow_links && is_symlink,
        )?,
    };
    Some(node_from_tuple(
        dir, children, data, is_file, depth, walk_data,
    ))
}

fn node_from_tuple(
    dir: PathBuf,
    children: Vec<Node>,
    data: MetadataTuple,
    is_file: bool,
    depth: usize,
    walk_data: &WalkData,
) -> Node {
    let by_filecount = walk_data.by_filecount;
    let by_filetime = &walk_data.by_filetime;
    let inode_device = data.1;

    // Leaf files (`is_file == true`) only reach here from `process_entry`,
    // where `ignore_file` has already evaluated regex and file-time filters
    // and discarded non-matches. Directories (`is_file == false`) are not
    // skipped in `ignore_file` so we still evaluate filters here to zero out
    // non-matching directory block sizes.
    let filtered_out = !is_file
        && (by_filecount
            || is_filtered_out_due_to_regex(walk_data.filter_regex, &dir)
            || is_filtered_out_due_to_invert_regex(walk_data.invert_filter_regex, &dir)
            || [
                (&walk_data.filter_modified_time, data.2.0),
                (&walk_data.filter_accessed_time, data.2.1),
                (&walk_data.filter_changed_time, data.2.2),
            ]
            .iter()
            .any(|(filter_time, actual_time)| {
                is_filtered_out_due_to_file_time(filter_time, *actual_time)
            }));

    let size = if filtered_out {
        0
    } else if by_filecount {
        1
    } else if by_filetime.is_some() {
        match by_filetime {
            Some(FileTime::Modified) => data.2.0.unsigned_abs(),
            Some(FileTime::Accessed) => data.2.1.unsigned_abs(),
            Some(FileTime::Changed) => data.2.2.unsigned_abs(),
            None => unreachable!(),
        }
    } else {
        data.0
    };

    if is_file && children.is_empty() {
        Node::File(FileNode {
            name: dir.into_boxed_path(),
            size,
            inode_device,
        })
    } else {
        Node::Dir(Box::new(DirNode {
            name: dir,
            size,
            children,
            inode_device,
            depth,
        }))
    }
}

impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        self.size() == other.size() && self.name() == other.name()
    }
}

impl Ord for Node {
    fn cmp(&self, other: &Self) -> Ordering {
        self.size()
            .cmp(&other.size())
            .then_with(|| self.name().cmp(other.name()))
    }
}

impl PartialOrd for Node {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn test_compact_node_sizes() {
        assert_eq!(std::mem::size_of::<FileNode>(), 48);
        assert!(std::mem::size_of::<Node>() <= 56);
    }

    #[test]
    fn test_set_name_updates_file_and_dir() {
        let mut file = Node::File(FileNode {
            name: PathBuf::from("old_file").into_boxed_path(),
            size: 10,
            inode_device: None,
        });
        file.set_name(PathBuf::from("new_file"));
        assert_eq!(file.name(), Path::new("new_file"));

        let mut dir = Node::Dir(Box::new(DirNode {
            name: PathBuf::from("old_dir"),
            size: 20,
            children: vec![],
            inode_device: None,
            depth: 0,
        }));
        dir.set_name(PathBuf::from("new_dir"));
        assert_eq!(dir.name(), Path::new("new_dir"));
    }
}
