//! Custom-named compatibility surface for converted userspace apps.
//!
//! These are AlphaOS names, deliberately not Windows names. They map to the
//! existing 500-ID ABI. This is a naming/import layer only — it does NOT
//! emulate Win32, ntdll, or any Windows DLL. A program must be compiled against
//! these names (or relinked to call the mapped IDs) to use it.

use crate::SyscallId;

pub const AOS_EXIT: u64 = SyscallId::Exit as u64;
pub const AOS_WRITE: u64 = SyscallId::Write as u64;
pub const AOS_READ: u64 = SyscallId::Read as u64;
pub const AOS_OPEN: u64 = SyscallId::Open as u64;
pub const AOS_CLOSE: u64 = SyscallId::Close as u64;
pub const AOS_FILE_READ: u64 = SyscallId::FileRead as u64;
pub const AOS_FILE_WRITE: u64 = SyscallId::FileWrite as u64;
pub const AOS_SEEK: u64 = SyscallId::Seek as u64;
pub const AOS_STAT: u64 = SyscallId::Stat as u64;
pub const AOS_MAP_MEMORY: u64 = SyscallId::MapMemory as u64;
pub const AOS_UNMAP_MEMORY: u64 = SyscallId::UnmapMemory as u64;
pub const AOS_HEAP_ALLOC: u64 = SyscallId::HeapAlloc as u64;
pub const AOS_HEAP_FREE: u64 = SyscallId::HeapFree as u64;
pub const AOS_CLOCK: u64 = SyscallId::ClockGetTime as u64;
pub const AOS_SLEEP: u64 = SyscallId::Sleep as u64;
pub const AOS_GET_PID: u64 = SyscallId::GetPid as u64;
pub const AOS_SPAWN: u64 = SyscallId::Spawn as u64;
pub const AOS_WAIT: u64 = SyscallId::Wait as u64;
pub const AOS_CONSOLE_WRITE: u64 = SyscallId::ConsoleWrite as u64;

pub const NAMES: &[(&str, u64)] = &[
    ("AosExit", AOS_EXIT),
    ("AosWrite", AOS_WRITE),
    ("AosRead", AOS_READ),
    ("AosOpen", AOS_OPEN),
    ("AosClose", AOS_CLOSE),
    ("AosFileRead", AOS_FILE_READ),
    ("AosFileWrite", AOS_FILE_WRITE),
    ("AosSeek", AOS_SEEK),
    ("AosStat", AOS_STAT),
    ("AosMapMemory", AOS_MAP_MEMORY),
    ("AosUnmapMemory", AOS_UNMAP_MEMORY),
    ("AosHeapAlloc", AOS_HEAP_ALLOC),
    ("AosHeapFree", AOS_HEAP_FREE),
    ("AosClock", AOS_CLOCK),
    ("AosSleep", AOS_SLEEP),
    ("AosGetPid", AOS_GET_PID),
    ("AosSpawn", AOS_SPAWN),
    ("AosWait", AOS_WAIT),
    ("AosConsoleWrite", AOS_CONSOLE_WRITE),
];

pub fn lookup(name: &str) -> Option<u64> {
    NAMES.iter().find(|(n, _)| *n == name).map(|(_, id)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_map_to_abi_ids() {
        assert_eq!(lookup("AosExit"), Some(SyscallId::Exit as u64));
        assert_eq!(lookup("AosFileWrite"), Some(SyscallId::FileWrite as u64));
        assert_eq!(lookup("AosHeapAlloc"), Some(SyscallId::HeapAlloc as u64));
        assert_eq!(lookup("WriteFile"), None);
        assert_eq!(lookup("NtWriteFile"), None);
    }
    #[test]
    fn all_names_are_within_abi() {
        for (_, id) in NAMES {
            assert!((*id as usize) < crate::SYSCALL_COUNT);
        }
    }
}
