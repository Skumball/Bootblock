//! Building the emulator's hard disk from host files and attaching it to the IDE port.

use chipset::ide::AtaDrive;
use storage::{ffs, rdb, Node};

use crate::Machine;

/// Build a single bootable FFS partition (DH0) holding `root` entries, with free space
/// for saves and WHDLoad's temporary files.
pub fn build_boot_disk(volume: &str, root: &[Node]) -> Result<rdb::Disk, storage::Error> {
    let needed = ffs::blocks_needed(root);
    let blocks = rdb::round_to_cyls(needed + needed / 4 + 4096);
    let part = ffs::build(volume, root, blocks)?;
    Ok(rdb::build(&[rdb::Partition { drive: "DH0".into(), boot_pri: 0, bootable: true, image: part }]))
}

impl Machine {
    /// Attach a disk image as the IDE master drive.
    pub fn attach_disk(&mut self, disk: &rdb::Disk) {
        self.bus.gayle.drive = Some(AtaDrive::new(disk.image.clone(), disk.cylinders as u16, rdb::HEADS as u8, rdb::SECTORS as u8));
    }

    /// Current contents of the first partition (reflecting writes made by the Amiga).
    pub fn read_partition(&self, disk: &rdb::Disk) -> Option<Result<(String, Vec<Node>), storage::Error>> {
        let d = self.bus.gayle.drive.as_ref()?;
        let start = disk.part_start[0] as usize * ffs::BSIZE;
        let end = disk.part_start.get(1).map_or(d.image.len(), |&b| b as usize * ffs::BSIZE);
        Some(ffs::read(&d.image[start..end]))
    }
}
