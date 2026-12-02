//! Partition tables (MBR/GPT), the lost-partition scanner, and restoring a found partition
//! (`restore`, the only module that writes to a disk).

pub mod apple;
pub mod boot;
pub mod gpt;
pub mod mbr;
pub mod restore;
pub mod scanner;
