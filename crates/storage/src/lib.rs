//! Amiga hard disk images for the emulator: an FFS (`DOS\1`) partition built from host
//! files, wrapped in a Rigid Disk Block, plus a reader used for tests and to copy changed
//! files (saves, high scores) back to the host.

pub mod ffs;
pub mod rdb;
pub mod zip;

/// A file or directory to put into (or read out of) an FFS partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    File { name: String, data: Vec<u8>, protect: u32 },
    Dir { name: String, children: Vec<Node> },
}

impl Node {
    pub fn name(&self) -> &str {
        match self {
            Node::File { name, .. } | Node::Dir { name, .. } => name,
        }
    }

    pub fn file(name: &str, data: impl Into<Vec<u8>>) -> Node {
        Node::File { name: name.into(), data: data.into(), protect: 0 }
    }

    pub fn dir(name: &str, children: Vec<Node>) -> Node {
        Node::Dir { name: name.into(), children }
    }

    /// Read a host directory tree.
    pub fn from_host_dir(name: &str, path: &std::path::Path) -> std::io::Result<Node> {
        let mut children = Vec::new();
        let mut entries: Vec<_> = std::fs::read_dir(path)?.collect::<Result<_, _>>()?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let n = e.file_name().to_string_lossy().into_owned();
            let ft = e.file_type()?;
            if ft.is_dir() {
                children.push(Node::from_host_dir(&n, &e.path())?);
            } else if ft.is_file() {
                children.push(Node::file(&n, std::fs::read(e.path())?));
            }
        }
        Ok(Node::dir(name, children))
    }

    /// Total bytes of file data below this node.
    pub fn data_size(&self) -> usize {
        match self {
            Node::File { data, .. } => data.len(),
            Node::Dir { children, .. } => children.iter().map(Node::data_size).sum(),
        }
    }

    /// Number of entries (files and directories) below and including this node.
    pub fn count(&self) -> usize {
        match self {
            Node::File { .. } => 1,
            Node::Dir { children, .. } => 1 + children.iter().map(Node::count).sum::<usize>(),
        }
    }

    pub fn find(&self, path: &str) -> Option<&Node> {
        let mut cur = self;
        for part in path.split('/').filter(|p| !p.is_empty()) {
            match cur {
                Node::Dir { children, .. } => {
                    cur = children.iter().find(|c| c.name().eq_ignore_ascii_case(part))?;
                }
                Node::File { .. } => return None,
            }
        }
        Some(cur)
    }
}

#[derive(Debug)]
pub enum Error {
    DiskFull,
    Corrupt(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::DiskFull => write!(f, "the files do not fit into the partition"),
            Error::Corrupt(what) => write!(f, "corrupt filesystem: {what}"),
        }
    }
}

impl std::error::Error for Error {}
