//! arch/loongarch64/src/program.rs
//!
//! The constants the boot asks every machine for, and the boot's own demo
//! program.
//!
//! A contest disk replaces the demo programs, so the byte array here is only
//! what runs when no volume was mounted.  Keeping it a real LoongArch program
//! rather than empty bytes matters: the shared kernel builds three tasks from
//! it before it learns whether a disk exists, and a stub would be a silent
//! fault on every boot without one.
//!
//! The program is nine instructions plus a three-byte string: print "12\n"
//! with `WriteDebug`, then exit.  `WriteDebug(buffer, length)` is the native
//! call a boot program uses before it owns any descriptor; native `Write`
//! would need fd 1, which only a Linux-mode contest task receives.  The
//! newline matters because a partial line is held until the task exits.
//!
//! Its `syscall` instructions use the register convention the kernel's trap
//! handler reads (`a7` for the number, `a0`..`a2` for arguments).  Built-in
//! demo tasks run in the kernel's *native* ABI, so `$a7` carries native
//! WriteDebug=1 and Exit=3; contest ELFs carry Linux 64 and 93 and are
//! spawned in Linux mode instead.
//!
//! Each demo is mapped into its own 1 GiB window, so the string address has
//! to be built from `number`.  A fixed address worked only for program 1:
//! programs 2 and 3 asked the kernel for a buffer in another address space,
//! and the user-pointer walk correctly refused it.

/// `EM_LOONGARCH`, from the ELF specification's machine numbers.
pub const ELF_MACHINE: u16 = 258;

/// Nine 32-bit instructions followed by the three bytes they print.
pub const PROGRAM_LEN: usize = 9 * 4 + 3;

pub const PIPE_READER: u16 = 2;
pub const PIPE_WRITER: u16 = 3;
pub const SLEEP_MICROSECONDS: u64 = 20_000;

/// The first user window.  This is the same constant the kernel names
/// `address_space::USER_BASE`; this crate cannot depend on the kernel, and
/// the boot's own programs are the one place the two must agree.
const USER_BASE: u64 = 0x80_0000_0000;
/// One program's window, likewise the kernel's `USER_WINDOW`.
const PROGRAM_WINDOW: u64 = 0x4000_0000;
/// The string follows the nine instructions, so its offset is 36 bytes.
const STRING_OFFSET: u64 = 9 * 4;

/// The user address at which a numbered program's "12\n" lives.
fn string_address(number: u16) -> u64 {
    USER_BASE + (number as u64) * PROGRAM_WINDOW + STRING_OFFSET
}

/// Encode `lu12i.w $rd, imm20`: opcode in bits 31..25, immediate in 24..5.
fn lu12i(rd: u32, imm: u64) -> u32 {
    0x1400_0000 | (((imm & 0xf_ffff) as u32) << 5) | rd
}

/// Encode `lu32i.d $rd, imm20`, same field layout as `lu12i.w`.
fn lu32i(rd: u32, imm: u64) -> u32 {
    0x1600_0000 | (((imm & 0xf_ffff) as u32) << 5) | rd
}

/// Encode `ori $rd, $rj, imm12`, immediate in bits 21..10.
fn ori(rd: u32, rj: u32, imm: u64) -> u32 {
    0x0380_0000 | (((imm & 0xfff) as u32) << 10) | (rj << 5) | rd
}

/// Encode `addi.d $rd, $zero, imm`, for the small argument numbers.
#[cfg(test)]
fn addi(rd: u32, imm: u32) -> u32 {
    // The signed 12-bit immediate occupies bits 21..10.
    0x02c0_0000 | (((imm & 0xfff) << 10) & 0x003f_fc00) | rd
}

/// Three instructions that put `string_address(number)` into `$a0`.
///
/// `li.d` expands to a 20-bit high half (`lu32i.d`), a 20-bit page-aligned
/// low half (`lu12i.w`) and a 12-bit offset (`ori`).  The low half can have
/// its top bit set for programs 2 and 3; `lu12i.w` sign-extends it, but the
/// following `lu32i.d` overwrites bits 63..32, so the low 32 bits are exactly
/// the address the program uses.  Verified against
/// `loongarch64-linux-gnu-as` for numbers 1, 2 and 3.
fn address_words(number: u16) -> [u32; 3] {
    let address = string_address(number);
    [
        lu12i(4, address >> 12), // $a0
        ori(4, 4, address & 0xfff),
        lu32i(4, address >> 32),
    ]
}

/// The demo program, as little-endian LoongArch words.
///
/// ```text
/// li.d    $a0, string_address(number)   # "12\n" in this program's window
/// addi.d  $a1, $zero, 3                 # length
/// addi.d  $a7, $zero, 1                 # native WriteDebug
/// syscall 0
/// addi.d  $a0, $zero, 0
/// addi.d  $a7, $zero, 3                 # native Exit
/// syscall 0
/// .ascii "12\n"                         # at offset 36
/// ```
pub fn program_bytes(number: u16) -> [u8; PROGRAM_LEN] {
    let address = address_words(number);
    // The remaining instructions were assembled with
    // `loongarch64-linux-gnu-as`.
    const TAIL: [u32; 6] = [
        0x02c0_0c05, // addi.d $a1, $zero, 3
        0x02c0_040b, // addi.d $a7, $zero, 1 (native WriteDebug)
        0x002b_0000, // syscall 0
        0x02c0_0004, // addi.d $a0, $zero, 0
        0x02c0_0c0b, // addi.d $a7, $zero, 3 (native Exit)
        0x002b_0000, // syscall 0
    ];
    let words = [
        address[0], address[1], address[2], TAIL[0], TAIL[1], TAIL[2], TAIL[3], TAIL[4], TAIL[5],
    ];
    let mut bytes = [0u8; PROGRAM_LEN];
    for (index, word) in words.iter().enumerate() {
        bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    bytes[STRING_OFFSET as usize..STRING_OFFSET as usize + 3].copy_from_slice(b"12\n");
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read back the immediate fields the way the machine does.
    fn addressed(word: u32) -> u64 {
        let imm = ((word >> 5) & 0xf_ffff) as u64;
        // `lu12i.w` sign-extends its 20-bit immediate before shifting.
        let signed = if imm & (1 << 19) != 0 {
            imm | !0xf_ffff
        } else {
            imm
        };
        signed << 12
    }

    #[test]
    fn each_program_points_at_its_own_string() {
        for number in 1..=3u16 {
            let words = address_words(number);
            let hi = (((words[2] >> 5) & 0xf_ffff) as u64) << 32;
            let low = addressed(words[0]) | (((words[1] >> 10) & 0xfff) as u64);
            assert_eq!(hi | (low & 0xffff_ffff), string_address(number));
            let bytes = program_bytes(number);
            assert_eq!(
                &bytes[STRING_OFFSET as usize..STRING_OFFSET as usize + 3],
                b"12\n"
            );
        }
    }

    #[test]
    fn the_demo_uses_native_syscall_numbers() {
        let bytes = program_bytes(1);
        let words: [u32; 9] = core::array::from_fn(|i| {
            u32::from_le_bytes([
                bytes[i * 4],
                bytes[i * 4 + 1],
                bytes[i * 4 + 2],
                bytes[i * 4 + 3],
            ])
        });
        assert_eq!(words[4], addi(11, 1)); // WriteDebug
        assert_eq!(words[5], 0x002b_0000);
        assert_eq!(words[7], addi(11, 3)); // Exit
        assert_eq!(words[8], 0x002b_0000);
    }
}
