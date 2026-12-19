//! kernel/src/process/linux_start.rs
//!
//! What a Linux program finds on its stack when it starts.
//!
//! A Linux `_start` reads its whole world from the stack pointer: `argc`,
//! then the `argv` pointers and a null, then the `envp` pointers and a null,
//! then the auxiliary vector, pairs of `(type, value)` ending in `AT_NULL`.
//! The strings those pointers name sit above them.  musl and glibc both read
//! the auxiliary vector before `main`: `AT_PHDR` and `AT_PHNUM` are how a
//! static program finds its own `PT_TLS`, `AT_RANDOM` seeds glibc's stack
//! guard, and `AT_PAGESZ` sizes malloc.  A stack with only `argc` and
//! `argv[0]` was enough for the basic group's programs and not for busybox.
//!
//! The layout is computed here as bytes, apart from any page table, so a host
//! test can check every word.  The exec path copies the bytes into the
//! program's stack frames.

use alloc::string::String;
use alloc::vec::Vec;

/// What a Linux program is started with: its arguments and its environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LinuxStart {
    /// `argv`, `argv[0]` first.
    pub argv: Vec<String>,
    /// `envp`, as `NAME=value` strings.
    pub envp: Vec<String>,
}

impl LinuxStart {
    /// A start with `argv` as given and the default environment.
    pub fn with_arguments(argv: Vec<String>) -> Self {
        Self {
            argv,
            envp: DEFAULT_ENVIRONMENT
                .iter()
                .map(|entry| String::from(*entry))
                .collect(),
        }
    }
}

/// The environment a program the kernel starts directly is given.
///
/// `PATH` names where busybox's applets are looked for by a shell, and
/// `HOME` and `USER` are what its applets print when asked.
pub const DEFAULT_ENVIRONMENT: &[&str] = &[
    "PATH=/bin:/usr/bin:/sbin:/usr/sbin",
    "HOME=/",
    "USER=root",
    "LOGNAME=root",
    "SHELL=/bin/sh",
    "TERM=vt100",
];

/// `AT_PHDR`: where the program header table is mapped.
pub const AT_PHDR: usize = 3;
/// `AT_PHENT`: how large one program header is.
pub const AT_PHENT: usize = 4;
/// `AT_PHNUM`: how many program headers there are.
pub const AT_PHNUM: usize = 5;
/// `AT_PAGESZ`: the page size.
pub const AT_PAGESZ: usize = 6;
/// `AT_BASE`: the interpreter's base, zero for a static program.
pub const AT_BASE: usize = 7;
/// `AT_FLAGS`: no flags.
pub const AT_FLAGS: usize = 8;
/// `AT_ENTRY`: the program's entry point.
pub const AT_ENTRY: usize = 9;
/// `AT_UID`: the real user id.
pub const AT_UID: usize = 11;
/// `AT_EUID`: the effective user id.
pub const AT_EUID: usize = 12;
/// `AT_GID`: the real group id.
pub const AT_GID: usize = 13;
/// `AT_EGID`: the effective group id.
pub const AT_EGID: usize = 14;
/// `AT_HWCAP`: the machine's capability bits; none are claimed.
pub const AT_HWCAP: usize = 16;
/// `AT_CLKTCK`: the tick rate `times` counts in.
pub const AT_CLKTCK: usize = 17;
/// `AT_SECURE`: not a set-id program.
pub const AT_SECURE: usize = 23;
/// `AT_RANDOM`: sixteen random bytes on the stack.
pub const AT_RANDOM: usize = 25;
/// `AT_EXECFN`: the path the program was started from.
pub const AT_EXECFN: usize = 31;

/// The size of one ELF64 program header, for `AT_PHENT`.
pub const PROGRAM_HEADER_BYTES: usize = 56;

/// The auxiliary entries every program gets, apart from the two that point
/// into the stack itself (`AT_RANDOM`, `AT_EXECFN`), which
/// [`stack_block`] adds once it knows where they are.
///
/// `program_headers` is zero when no loaded segment carries the table, and
/// then `AT_PHDR` is left out rather than given as a null pointer.
pub fn auxiliary(
    entry: usize,
    program_headers: usize,
    program_header_count: usize,
    page_size: usize,
    ticks_per_second: usize,
) -> Vec<(usize, usize)> {
    let mut entries = Vec::with_capacity(16);
    if program_headers != 0 {
        entries.push((AT_PHDR, program_headers));
        entries.push((AT_PHENT, PROGRAM_HEADER_BYTES));
        entries.push((AT_PHNUM, program_header_count));
    }
    entries.extend_from_slice(&[
        (AT_PAGESZ, page_size),
        (AT_BASE, 0),
        (AT_FLAGS, 0),
        (AT_ENTRY, entry),
        (AT_UID, 0),
        (AT_EUID, 0),
        (AT_GID, 0),
        (AT_EGID, 0),
        (AT_HWCAP, 0),
        (AT_CLKTCK, ticks_per_second),
        (AT_SECURE, 0),
    ]);
    entries
}

/// The bytes at the top of a new program's stack, and the stack pointer.
///
/// `top` is one past the highest stack byte.  The answer's bytes cover
/// `sp..top` exactly, with `sp` 16-byte aligned as both psABIs require, and
/// every pointer in them is an address in that range.
///
/// From `sp` upward: `argc`, the `argv` pointers and a null, the `envp`
/// pointers and a null, the `auxiliary` pairs followed by `AT_RANDOM`,
/// `AT_EXECFN` and `AT_NULL`; then the strings, and the sixteen random bytes
/// last.
pub fn stack_block(
    top: usize,
    start: &LinuxStart,
    execfn: &str,
    auxiliary: &[(usize, usize)],
    random: [u8; 16],
) -> (usize, Vec<u8>) {
    const WORD: usize = core::mem::size_of::<u64>();

    // The strings, in the order the pointers name them, then the random
    // bytes on a 16-byte boundary of their own.
    let mut strings: Vec<u8> = Vec::new();
    let mut argv_at = Vec::with_capacity(start.argv.len());
    for argument in &start.argv {
        argv_at.push(strings.len());
        strings.extend_from_slice(argument.as_bytes());
        strings.push(0);
    }
    let mut envp_at = Vec::with_capacity(start.envp.len());
    for variable in &start.envp {
        envp_at.push(strings.len());
        strings.extend_from_slice(variable.as_bytes());
        strings.push(0);
    }
    let execfn_at = strings.len();
    strings.extend_from_slice(execfn.as_bytes());
    strings.push(0);
    while !strings.len().is_multiple_of(16) {
        strings.push(0);
    }
    let random_at = strings.len();
    strings.extend_from_slice(&random);

    let strings_base = (top - strings.len()) & !15;
    let words = 1 + start.argv.len() + 1 + start.envp.len() + 1 + 2 * (auxiliary.len() + 3);
    let sp = (strings_base - words * WORD) & !15;

    let mut block = alloc::vec![0u8; top - sp];
    let mut cursor = 0;
    let mut push = |value: usize| {
        block[cursor..cursor + WORD].copy_from_slice(&(value as u64).to_le_bytes());
        cursor += WORD;
    };
    push(start.argv.len());
    for offset in &argv_at {
        push(strings_base + offset);
    }
    push(0);
    for offset in &envp_at {
        push(strings_base + offset);
    }
    push(0);
    for &(kind, value) in auxiliary {
        push(kind);
        push(value);
    }
    push(AT_RANDOM);
    push(strings_base + random_at);
    push(AT_EXECFN);
    push(strings_base + execfn_at);
    push(0);
    push(0);

    let at = strings_base - sp;
    block[at..at + strings.len()].copy_from_slice(&strings);
    (sp, block)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(block: &[u8], sp: usize, address: usize) -> usize {
        let at = address - sp;
        u64::from_le_bytes(block[at..at + 8].try_into().unwrap()) as usize
    }

    fn string(block: &[u8], sp: usize, address: usize) -> String {
        let at = address - sp;
        let end = block[at..].iter().position(|byte| *byte == 0).unwrap();
        String::from_utf8(block[at..at + end].to_vec()).unwrap()
    }

    fn start() -> LinuxStart {
        LinuxStart {
            argv: alloc::vec![String::from("./busybox"), String::from("sh")],
            envp: alloc::vec![String::from("PATH=/bin")],
        }
    }

    #[test]
    fn the_stack_pointer_is_aligned_and_the_block_reaches_the_top() {
        let top = 0x80_4010_0000;
        let (sp, block) = stack_block(top, &start(), "./busybox", &[], [7; 16]);
        assert_eq!(sp % 16, 0);
        assert_eq!(sp + block.len(), top);
    }

    #[test]
    fn argc_argv_and_envp_are_where_start_reads_them() {
        let top = 0x80_4010_0000;
        let (sp, block) = stack_block(top, &start(), "./busybox", &[], [7; 16]);
        assert_eq!(word(&block, sp, sp), 2, "argc");
        assert_eq!(string(&block, sp, word(&block, sp, sp + 8)), "./busybox");
        assert_eq!(string(&block, sp, word(&block, sp, sp + 16)), "sh");
        assert_eq!(word(&block, sp, sp + 24), 0, "argv ends in a null");
        assert_eq!(string(&block, sp, word(&block, sp, sp + 32)), "PATH=/bin");
        assert_eq!(word(&block, sp, sp + 40), 0, "envp ends in a null");
    }

    #[test]
    fn the_auxiliary_vector_ends_in_random_execfn_and_null() {
        let top = 0x80_4010_0000;
        let auxiliary = auxiliary(0x1_0148, 0x1_0040, 6, 4096, 100);
        let (sp, block) = stack_block(top, &start(), "./busybox", &auxiliary, [7; 16]);
        let mut at = sp + 48;
        let mut seen = Vec::new();
        loop {
            let kind = word(&block, sp, at);
            let value = word(&block, sp, at + 8);
            at += 16;
            if kind == 0 {
                break;
            }
            seen.push((kind, value));
        }
        assert!(seen.contains(&(AT_PHDR, 0x1_0040)));
        assert!(seen.contains(&(AT_PHNUM, 6)));
        assert!(seen.contains(&(AT_ENTRY, 0x1_0148)));
        assert!(seen.contains(&(AT_PAGESZ, 4096)));
        let random = seen.iter().find(|entry| entry.0 == AT_RANDOM).unwrap().1;
        assert_eq!(random % 16, 0);
        assert_eq!(&block[random - sp..random - sp + 16], &[7; 16]);
        let execfn = seen.iter().find(|entry| entry.0 == AT_EXECFN).unwrap().1;
        assert_eq!(string(&block, sp, execfn), "./busybox");
    }

    #[test]
    fn no_program_header_table_leaves_out_at_phdr() {
        let entries = auxiliary(0x1000, 0, 4, 4096, 100);
        assert!(entries.iter().all(|entry| entry.0 != AT_PHDR));
    }
}
