//! kernel/src/loader.rs
//!
//! The ELF64 reader: what a program file must say before the kernel will map
//! it into an address space.
//!
//! ## Where this file ends and `programs` begins
//!
//! This module **reads** an image and says what it is: the entry point, the
//! segments, and the page plan for each.  It takes bytes and answers a value.
//! It never allocates a frame, never touches a page table, and never asks the
//! filesystem for anything, which is why every test here runs on a host
//! against ELF bytes built one field at a time.
//!
//! [`crate::programs`] is the other half and the opposite kind of code: it is
//! what the **boot** does with a program, pick a space, copy machine code in,
//! hand a pipe end through the stack, and enter it.  The exec path inside the
//! scheduler is the third caller: it builds a space from a file for a `fork`
//! or an `ExecProcess`.  Both of them call [`load`] and then map what it
//! answered; neither one parses a byte of ELF itself.
//!
//! So the test of the split is what a caller needs: to know whether a file is
//! a program this kernel can run, ask this module; to actually run one, the
//! caller must own the address space and the scheduler, and this module owns
//! neither.
//!
//! The parser is pure, bytes in, a layout out, and names no machine and no
//! page table, which is why its tests run on a host against ELF files built
//! one field at a time.  The *machine* answers one question only, which
//! program images are for: the expected `e_machine`, handed in by the caller
//! from `arch`'s own constant, because a loader that named a machine would be
//! a kernel file wearing an architecture's badge.
//!
//! One fixup belongs to [`load_relocated`].  A contest toolchain may emit a
//! position-independent file with `R_*_RELATIVE` entries: the pointer to a
//! string lives in the image as a link-time address, and moving the image to
//! a user window without adding the delta to that pointer leaves the program
//! reading a low address it never mapped.  The fixup is bounded to those
//! entries, applied to the file bytes before they are mapped, and refused by
//! name if a file asks for any relocation this loader does not perform.
//!
//! What is accepted is deliberately narrow.  A fixed-base `ET_EXEC` with
//! page-aligned `PT_LOAD` segments and no writable-executable page is exactly
//! what this tree's toolchain produces, and everything else is refused with a
//! named reason rather than interpreted: a loader that "handles" formats it
//! was not given is a loader that maps bytes whose meaning it guessed.

use crate::address_space::is_user_range;
use paging::PAGE_SIZE;

/// The most bytes one program image may carry.
///
/// The exec path reads a file **whole** before it maps any of it, and the
/// bound is what makes that honest: a file this size is one the caller
/// refuses before it allocates.  16 MiB covers the contest's largest static
/// program, the loongarch64 glibc `lmbench_all` at 8.4 MiB, with room to
/// spare, and is a quarter of the kernel heap the file is read into.
pub const MAX_IMAGE_BYTES: usize = 16 * 1024 * 1024;

/// The most `PT_LOAD` segments one accepted image may carry.
///
/// A fixed bound rather than a growable list: the segments come from a file a
/// caller handed over, and a count the file chooses is a count the caller
/// chooses.  This tree's toolchain emits two or three; the bound is generous
/// relative to that, and an image past it is one whose layout is refused
/// rather than one whose segments are silently dropped.
pub const MAX_SEGMENTS: usize = 8;

/// One `PT_LOAD` segment, as the loader will map it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// The virtual address the segment was linked at, page-aligned.
    pub virtual_address: usize,
    /// Where the segment's file bytes begin in the image.
    pub file_offset: usize,
    /// How many bytes the file carries for this segment.
    pub file_size: usize,
    /// How much memory the segment occupies, `file_size` plus the zero-fill
    /// a `memsz > filesz` segment asks for, which is what a BSS is.
    pub memory_size: usize,
    /// Whether the segment may be written.
    pub writable: bool,
    /// Whether the segment may be executed.
    pub executable: bool,
}

/// A program image the loader accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Image {
    /// The address the program starts at, inside one of the segments.
    pub entry: usize,
    /// The accepted `PT_LOAD` segments, in file order.
    pub segments: [Segment; MAX_SEGMENTS],
    /// How many of `segments` are in use.
    pub segment_count: usize,
    /// Where the program header table is once the image is mapped, or zero
    /// when no `PT_LOAD` carries it.  A Linux program reads it from `AT_PHDR`
    /// to find its own `PT_TLS`.
    pub program_headers: usize,
    /// How many entries the program header table holds, for `AT_PHNUM`.
    pub program_header_count: usize,
}

impl Image {
    /// The segments, as a slice.
    pub fn segments(&self) -> &[Segment] {
        &self.segments[..self.segment_count]
    }

    /// The last byte of the last segment, which is where the stack the exec
    /// maps goes: one page above the image's own end.
    pub fn image_top(&self) -> Option<usize> {
        self.segments()
            .iter()
            .map(|segment| segment.virtual_address + segment.memory_size)
            .max()
    }

    /// Move an image's fixed base by `delta`, returning the relocated image.
    ///
    /// A contest program is linked at `0x1000`, below this kernel's user
    /// window.  Its segments and entry are otherwise complete and need no
    /// relocation processing, so adding a page-aligned delta to each virtual
    /// address maps it into a user window unchanged.  The delta must be page
    /// aligned: the loader checks segment file offsets against virtual
    /// addresses modulo a page, and a non-page delta would break the
    /// congruence the mapping walks depend on.
    pub fn relocate(self, delta: usize) -> Self {
        debug_assert_eq!(delta % PAGE_SIZE, 0);
        let mut relocated = self;
        relocated.entry += delta;
        for segment in relocated.segments[..relocated.segment_count].iter_mut() {
            segment.virtual_address += delta;
        }
        relocated
    }
}

/// Why an image was refused, as the words a boot line can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    /// Fewer than the ELF header's 64 bytes.
    TooShort,
    /// The bytes do not begin with the ELF magic.
    BadMagic,
    /// The image is 32-bit or otherwise not this kernel's width.
    NotElf64,
    /// The image is big-endian; this kernel reads little-endian.
    BadEndian,
    /// `e_type` is neither `ET_EXEC` nor a dynamic-free `ET_DYN`: this loader
    /// maps no image that expects relocation processing or an interpreter,
    /// there being no linker and no interpreter to give it what it wants.
    NotExecutable,
    /// `e_machine` is not the machine the caller expected.
    WrongMachine,
    /// The program-header table is missing, undersized, or past the file.
    BadProgramHeaders,
    /// More `PT_LOAD` segments than [`MAX_SEGMENTS`].
    TooManySegments,
    /// A segment this loader will not map: misaligned, past the file, beyond
    /// the user window, unreadable, writable-and-executable, or overlapping a
    /// previous one.
    BadSegment,
    /// The entry point is not inside an executable segment.
    EntryOutsideCode,
    /// The file asks for a relocation the loader cannot apply.
    Relocation,
}

impl LoadError {
    /// The reason, as the words a log line carries.
    pub fn as_str(self) -> &'static str {
        match self {
            LoadError::TooShort => "truncated",
            LoadError::BadMagic => "not an elf image",
            LoadError::NotElf64 => "not a 64-bit elf image",
            LoadError::BadEndian => "not little-endian",
            LoadError::NotExecutable => "not a fixed-base executable",
            LoadError::WrongMachine => "built for another machine",
            LoadError::BadProgramHeaders => "no readable program-header table",
            LoadError::TooManySegments => "too many loadable segments",
            LoadError::BadSegment => "a segment the loader will not map",
            LoadError::EntryOutsideCode => "the entry point is outside the code",
            LoadError::Relocation => "a relocation the loader cannot apply",
        }
    }
}

/// The ELF header's own constants, spelled once.
const MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const CLASS_ELF64: u8 = 2;
const DATA_LITTLE_ENDIAN: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PROGRAM_HEADER_SIZE: usize = 56;
const HEADER_SIZE: usize = 64;

// The dynamic tags a relative fixup needs.  `DT_RELA` names the table,
// `DT_RELASZ` its byte length, and `DT_RELAENT` the stride of one entry.
const DT_NULL: u64 = 0;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
// Tags that name a relocation table this loader does not apply: `REL`
// entries without an addend, PLT fixups beside the relative table, and
// `RELR` bitmaps.  Their presence is refused rather than skipped, because
// the pointers they name would otherwise reach user mode unfixed.
const DT_PLTRELSZ: u64 = 2;
const DT_REL: u64 = 17;
const DT_RELSZ: u64 = 18;
const DT_RELENT: u64 = 19;
const DT_PLTREL: u64 = 20;
const DT_JMPREL: u64 = 23;
const DT_RELRSZ: u64 = 35;
const DT_RELR: u64 = 36;
const DT_RELRENT: u64 = 37;
/// One `Elf64_Rela`: `r_offset`, `r_info`, `r_addend`.
const RELA_ENTRY_SIZE: usize = 24;
const FLAG_EXECUTE: u32 = 1;
const FLAG_WRITE: u32 = 2;
const FLAG_READ: u32 = 4;

/// Read a u16 at `offset`, little-endian, or fail.
fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

/// Read a u32 at `offset`, little-endian, or fail.
fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// Read a u64 at `offset`, little-endian, or fail.
fn u64_at(bytes: &[u8], offset: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(offset..offset + 8)?.try_into().ok()?,
    ))
}

/// Read one `PT_LOAD` program header at `offset`, or fail.
fn segment_at(bytes: &[u8], offset: usize) -> Option<(Segment, u32)> {
    let p_type = u32_at(bytes, offset)?;
    let p_flags = u32_at(bytes, offset + 4)?;
    let p_offset = u64_at(bytes, offset + 8)?;
    let p_vaddr = u64_at(bytes, offset + 16)?;
    let p_filesz = u64_at(bytes, offset + 32)?;
    let p_memsz = u64_at(bytes, offset + 40)?;

    if p_type != PT_LOAD {
        return None;
    }

    let _ = u64_at(bytes, offset + 24)?; // p_paddr, ignored: the vaddr is the truth.
    let _ = u64_at(bytes, offset + 48)?; // p_align, ignored: alignment is checked directly.

    Some((
        Segment {
            virtual_address: p_vaddr as usize,
            file_offset: p_offset as usize,
            file_size: p_filesz as usize,
            memory_size: p_memsz as usize,
            writable: p_flags & FLAG_WRITE != 0,
            executable: p_flags & FLAG_EXECUTE != 0,
        },
        p_flags,
    ))
}

/// Validate one segment against the image it came from and the rules this
/// kernel maps by, answering it unchanged.
fn checked(
    segment: Segment,
    flags: u32,
    bytes: &[u8],
    policy: Policy,
) -> Result<Segment, LoadError> {
    // Page congruence: the mapping walks page by page, and the file offset
    // and the virtual address must agree *within* a page or the file's bytes
    // would land on the wrong one.  Real linkers emit offsets congruent to
    // the addresses (padding the file as little as possible), not individually
    // aligned, requiring alignment would refuse every real image.
    //
    // The file-range test uses `checked_add`, and that is the point of this
    // change.  `file_offset + file_size` is a sum of two numbers the **file**
    // chose: a shaped ELF can put `u64::MAX` in `p_offset`, and the debug
    // build then panics inside the kernel with an overflow while the release
    // build wraps to a small number that passes the length test.  The window
    // check below is not this check, which is what the comment here used to
    // claim: it covers `vaddr + memsz`, two different sums.  A program that
    // writes a shaped file into the filesystem and calls `ExecProcess`
    // reaches both.
    let Some(file_end) = segment.file_offset.checked_add(segment.file_size) else {
        return Err(LoadError::BadSegment);
    };
    if segment.file_offset % PAGE_SIZE != segment.virtual_address % PAGE_SIZE
        || segment.memory_size < segment.file_size
        || file_end > bytes.len()
    {
        return Err(LoadError::BadSegment);
    }
    // The window check is also the overflow check for `vaddr + memsz`:
    // `is_user_range` does its own `checked_add`, so a sum that wrapped
    // answers "outside" rather than wrapping into the window.  That is a
    // property of the function and not of this caller, which is why `pages`,
    // `overlaps`, the entry test and the dynamic test may add the two fields
    // without their own checks: every one of them runs on a segment this
    // function admitted.  A future caller that builds a `Segment` some other
    // way does not get that guarantee, which is what this paragraph is for.
    if !is_user_range(segment.virtual_address, segment.memory_size) {
        return Err(LoadError::BadSegment);
    }
    // Readable is the floor, the flag bit, not an inference: a segment the
    // program cannot read is not a segment this toolchain produces, and
    // mapping one would be interpreting a flag combination the loader has no
    // story for.
    if flags & FLAG_READ == 0 {
        return Err(LoadError::BadSegment);
    }
    // W^X: a page both written and executed is the one permission pair a
    // kernel refuses, because the program it belongs to is the program that
    // can rewrite its own code.  The contest runner's toolchain emits a single
    // RWE LOAD for programs that have no separate data segment; those bytes are
    // trusted and the contest policy admits them.  A native program still gets
    // the strict answer.
    if segment.writable && segment.executable && !policy.allow_writable_executable {
        return Err(LoadError::BadSegment);
    }
    Ok(segment)
}

/// Whether two accepted segments' pages overlap.
fn overlaps(a: &Segment, b: &Segment) -> bool {
    // The loader's window check has already refused every segment whose
    // `vaddr + memsz` would overflow, so plain addition cannot wrap here.
    a.virtual_address < b.virtual_address + b.memory_size
        && b.virtual_address < a.virtual_address + a.memory_size
}

/// One page's worth of a segment's mapping.
///
/// The loader's segments are *ranges*, and the mapping walks pages: which
/// page, which file bytes to copy into the frame (none for a page the file
/// does not reach, BSS), and how many.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PagePlan {
    /// The page-aligned virtual address the frame maps at.
    pub virtual_address: usize,
    /// Where the copied bytes begin in the image file.
    pub file_offset: usize,
    /// How many bytes to copy from the file into the frame.  The frame the
    /// pool hands out is already zeroed, so the rest of the page is BSS by
    /// construction.
    pub copy_len: usize,
    /// Where in the **frame** the copied bytes land: the segment's own start
    /// can sit mid-page, and a plan whose segment begins `0x78` bytes into
    /// the page copies at frame offset `0x78`, the bytes before it belonging
    /// to no segment.
    pub frame_offset: usize,
}

/// The pages one segment maps, yielded lowest first.
///
/// A plain iterator rather than an array: the page count is
/// `ceil((vaddr + memsz) / PAGE) - (vaddr / PAGE)`, which no fixed bound fits
/// honestly, and the caller allocates one frame per yield.
#[derive(Debug, Clone, Copy)]
pub struct SegmentPages {
    /// The segment's own start: the first page's copy begins here, because
    /// the bytes before it in the frame belong to no segment.
    vaddr: usize,
    /// The next page-aligned address to yield.
    next: usize,
    /// The segment's end, exclusive.
    end: usize,
    /// The file offset that corresponds to `vaddr`.
    file_offset: usize,
    /// The file offset where the segment's file bytes end, past this, the
    /// memory is the zero-fill.
    file_end: usize,
}

impl Iterator for SegmentPages {
    type Item = PagePlan;

    fn next(&mut self) -> Option<PagePlan> {
        if self.next >= self.end {
            return None;
        }
        let page_start = self.next;
        let page_end = (page_start + PAGE_SIZE) & !(PAGE_SIZE - 1);
        // The segment's portion of this page: the bytes before `vaddr` and
        // past `end` belong to no segment, and the frame is zeroed already.
        let memory_lo = self.vaddr.max(page_start);
        let memory_hi = self.end.min(page_end);
        // The file position that corresponds to `memory_lo`, and the copy's
        // length clipped at the file's end, everything past it is the
        // zero-fill.
        let file_at = self.file_offset + (memory_lo - self.vaddr);
        let copy_len = memory_hi - memory_lo;
        let copy_len = copy_len.min(self.file_end.saturating_sub(file_at));
        self.next = page_end;
        Some(PagePlan {
            virtual_address: page_start,
            file_offset: file_at,
            copy_len,
            frame_offset: memory_lo - page_start,
        })
    }
}

/// The pages one accepted segment maps, lowest first.
///
/// The first page typically carries the segment's own start inside it, a
/// segment whose `vaddr` is `...078` maps its first frame at `...000`, with
/// the file's bytes beginning `0x78` bytes into the frame and nothing before
/// them, and the last page is BSS whenever `memsz` outruns `filesz`.
pub fn pages(segment: &Segment) -> SegmentPages {
    SegmentPages {
        vaddr: segment.virtual_address,
        next: segment.virtual_address & !(PAGE_SIZE - 1),
        end: segment.virtual_address + segment.memory_size,
        file_offset: segment.file_offset,
        file_end: segment.file_offset + segment.file_size,
    }
}

/// Parse `bytes` as an ELF64 program image for `expected_machine`.
///
/// Pure: no allocation, no machine, no page table, the answer is a layout
/// the caller maps.  Every refusal is a named [`LoadError`], and every
/// accepted segment has been checked against the file it came from and the
/// window it will be mapped into, so the caller's mapping loop can be as
/// plain as the layout it was handed.
/// Which image shapes a load accepts.
///
/// The native exec path is strict: W^X and no interpreter.  The contest runner
/// attaches ELFs its own toolchain precompiled, and that toolchain emits shapes
/// this tree never would: a single read-write-execute `PT_LOAD` for programs
/// with no writable data, and a `PT_INTERP` string carried inside a LOAD that
/// no loader ever reads.  [`Policy::CONTEST`] admits exactly those two, and
/// nothing else: the segment's other checks (alignment, file range, window,
/// read bit, containment of DYNAMIC and INTERP) still apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// Accept a segment that is both writable and executable.
    pub allow_writable_executable: bool,
    /// Accept a `PT_INTERP` whose bytes a mapped LOAD carries.
    pub allow_interpreter: bool,
}

impl Policy {
    /// The strict policy of the tree's own programs and native exec.
    pub const STRICT: Self = Self {
        allow_writable_executable: false,
        allow_interpreter: false,
    };
    /// The relaxed policy of the contest runner's precompiled programs.
    pub const CONTEST: Self = Self {
        allow_writable_executable: true,
        allow_interpreter: true,
    };
}

pub fn load(bytes: &[u8], expected_machine: u16) -> Result<Image, LoadError> {
    load_inner(bytes, expected_machine, 0, Policy::STRICT)
}

/// Whether `bytes` is an `ET_EXEC` image: one linked at fixed addresses,
/// with no relocations to move it by.
pub fn is_fixed_executable(bytes: &[u8]) -> bool {
    bytes.len() >= HEADER_SIZE && bytes[..4] == MAGIC && u16_at(bytes, 16) == Some(ET_EXEC)
}

/// Parse a contest image that must run where it was linked.
///
/// The contest's static programs (busybox, lua, the libc tests) are
/// `ET_EXEC` files linked below the user window.  They carry no relocations,
/// so [`load_relocated`] cannot move them; they are validated at their own
/// addresses, which [`is_user_range`] admits when they fall in the machine's
/// low user range, under the same contest policy.
pub fn load_fixed(bytes: &[u8], expected_machine: u16) -> Result<Image, LoadError> {
    load_inner(bytes, expected_machine, 0, Policy::CONTEST)
}

/// Parse a contest image, fix its relative pointers, and move it to
/// `target_base` before validation.
///
/// A contest program is linked near `0x1000`, below this kernel's user window.
/// Adding `target_base - linked_base` to each segment's virtual address and
/// to the entry, *before* the window checks, maps it into a user window.
/// The same delta has to be added to every `R_*_RELATIVE` pointer the file
/// carries: a PIE's string address is stored as a link-time number, and a
/// program that reads it after the move otherwise reaches an unmapped low
/// page.  Those fixups are applied to the file bytes here, before mapping.
/// `target_base` must be page aligned: the file-offset congruence check
/// depends on the delta preserving page offsets.
pub fn load_relocated(
    bytes: &mut [u8],
    expected_machine: u16,
    target_base: usize,
) -> Result<Image, LoadError> {
    if bytes.len() < HEADER_SIZE {
        return Err(LoadError::TooShort);
    }
    if bytes[..4] != MAGIC {
        return Err(LoadError::BadMagic);
    }
    let linked_base = lowest_segment_base(bytes).ok_or(LoadError::BadProgramHeaders)?;
    let delta = target_base
        .checked_sub(linked_base)
        .ok_or(LoadError::BadSegment)?;
    // A relocated image is the contest runner's precompiled program.  Its
    // toolchain may emit a single writable-executable LOAD, a `PT_INTERP`
    // string it never consults, and relative relocations its static libc
    // would normally apply before `main`.  All three are runner-supplied
    // bytes the contest path owns; the native exec path still applies the
    // strict policy and does no fixup.
    apply_relative_relocations(bytes, expected_machine, delta)?;
    load_inner(bytes, expected_machine, delta, Policy::CONTEST)
}

/// The interpreter a dynamically linked image names in its `PT_INTERP`.
///
/// `None` for an image without one, or whose string is not a path: the
/// bytes are the file's, so a header that points outside it, or a name that
/// is not UTF-8, is answered as no interpreter rather than trusted.
pub fn interpreter_path(bytes: &[u8]) -> Option<&str> {
    if bytes.len() < HEADER_SIZE || bytes[..4] != MAGIC {
        return None;
    }
    let e_phoff = u64_at(bytes, 32)? as usize;
    let e_phentsize = u16_at(bytes, 54)? as usize;
    let e_phnum = u16_at(bytes, 56)? as usize;
    if e_phentsize != PROGRAM_HEADER_SIZE {
        return None;
    }
    for header in 0..e_phnum {
        let at = e_phoff.checked_add(header.checked_mul(PROGRAM_HEADER_SIZE)?)?;
        if u32_at(bytes, at)? != PT_INTERP {
            continue;
        }
        let offset = u64_at(bytes, at + 8)? as usize;
        let size = u64_at(bytes, at + 32)? as usize;
        let text = bytes.get(offset..offset.checked_add(size)?)?;
        let text = text.split(|byte| *byte == 0).next()?;
        return core::str::from_utf8(text)
            .ok()
            .filter(|path| !path.is_empty());
    }
    None
}

/// Parse a dynamically linked image and move it to `target_base`, leaving
/// its relocations alone.
///
/// The image's interpreter applies them, every kind, once it runs; a kernel
/// that applied the relative ones first would have the interpreter add the
/// base a second time to the words it had already moved.  The main program
/// and the interpreter both load this way.
pub fn load_dynamic(
    bytes: &[u8],
    expected_machine: u16,
    target_base: usize,
) -> Result<Image, LoadError> {
    if bytes.len() < HEADER_SIZE {
        return Err(LoadError::TooShort);
    }
    if bytes[..4] != MAGIC {
        return Err(LoadError::BadMagic);
    }
    let linked_base =
        lowest_segment_base(bytes).ok_or(LoadError::BadProgramHeaders)? & !(PAGE_SIZE - 1);
    let delta = target_base
        .checked_sub(linked_base)
        .ok_or(LoadError::BadSegment)?;
    load_inner(bytes, expected_machine, delta, Policy::CONTEST)
}

/// The `r_info` type of a relative relocation for one ELF machine.
///
/// The numbers are the ABIs' own: 3 is both `R_RISCV_RELATIVE` and
/// `R_LARCH_RELATIVE`, 8 is `R_X86_64_RELATIVE`, and 1024 is
/// `R_AARCH64_RELATIVE`.  A machine this kernel does not name gets no fixup;
/// [`load_inner`] will refuse its `e_machine` before any byte is mapped.
fn relative_relocation_type(machine: u16) -> Option<u32> {
    match machine {
        243 | 258 => Some(3),
        62 => Some(8),
        183 => Some(1024),
        _ => None,
    }
}

/// Add `delta` to every relative pointer in a contest image.
///
/// Only `R_*_RELATIVE` is applied.  Every other relocation is refused by
/// name: guessing what a file's fixup means would be interpreting bytes this
/// loader was not given a rule for, and the program would either fault or,
/// worse, read the wrong memory with a plausible address.
fn apply_relative_relocations(
    bytes: &mut [u8],
    expected_machine: u16,
    delta: usize,
) -> Result<(), LoadError> {
    let Some(kind) = relative_relocation_type(expected_machine) else {
        return Ok(());
    };
    let e_phoff = u64_at(bytes, 32).ok_or(LoadError::TooShort)? as usize;
    let e_phentsize = u16_at(bytes, 54).ok_or(LoadError::TooShort)? as usize;
    let e_phnum = u16_at(bytes, 56).ok_or(LoadError::TooShort)? as usize;
    if e_phentsize != PROGRAM_HEADER_SIZE || e_phnum == 0 {
        return Err(LoadError::BadProgramHeaders);
    }
    let table_end = e_phoff
        .checked_add(
            e_phnum
                .checked_mul(PROGRAM_HEADER_SIZE)
                .ok_or(LoadError::BadProgramHeaders)?,
        )
        .ok_or(LoadError::BadProgramHeaders)?;
    if table_end > bytes.len() {
        return Err(LoadError::BadProgramHeaders);
    }

    // A file without `PT_DYNAMIC` is a static executable and has nothing to
    // fix.  Its bytes still go through the normal validation below.
    let mut dynamic = None;
    for header in 0..e_phnum {
        let at = e_phoff
            .checked_add(
                header
                    .checked_mul(PROGRAM_HEADER_SIZE)
                    .ok_or(LoadError::BadProgramHeaders)?,
            )
            .ok_or(LoadError::BadProgramHeaders)?;
        if u32_at(bytes, at).ok_or(LoadError::BadProgramHeaders)? != PT_DYNAMIC {
            continue;
        }
        let offset = u64_at(bytes, at + 8).ok_or(LoadError::BadProgramHeaders)? as usize;
        let size = u64_at(bytes, at + 32).ok_or(LoadError::BadProgramHeaders)? as usize;
        let end = offset
            .checked_add(size)
            .ok_or(LoadError::BadProgramHeaders)?;
        if end > bytes.len() {
            return Err(LoadError::BadProgramHeaders);
        }
        dynamic = Some((offset, end));
        break;
    }
    let Some((dynamic_start, dynamic_end)) = dynamic else {
        return Ok(());
    };

    // Read the dynamic array as raw file bytes.  The program headers have
    // already named the part of the file that holds it, so no virtual-address
    // translation is needed to find the tags or the relocation table.
    let (mut rela, mut rela_size, mut rela_entry) = (None, None, None);
    let mut at = dynamic_start;
    while at.checked_add(16).is_some_and(|end| end <= dynamic_end) {
        let tag = u64_at(bytes, at).ok_or(LoadError::BadProgramHeaders)?;
        let value = u64_at(bytes, at + 8).ok_or(LoadError::BadProgramHeaders)? as usize;
        match tag {
            DT_NULL => break,
            DT_RELA => rela = Some(value),
            DT_RELASZ => rela_size = Some(value),
            DT_RELAENT => rela_entry = Some(value),
            DT_PLTRELSZ | DT_REL | DT_RELSZ | DT_RELENT | DT_PLTREL | DT_JMPREL | DT_RELRSZ
            | DT_RELR | DT_RELRENT => return Err(LoadError::Relocation),
            _ => {}
        }
        at += 16;
    }
    let (Some(offset), Some(size), Some(stride)) = (rela, rela_size, rela_entry) else {
        // No relocation table is the static case again.  A table with only
        // some of its three tags is a file whose meaning is incomplete, and
        // is refused below rather than silently skipped.
        if rela.is_none() && rela_size.is_none() && rela_entry.is_none() {
            return Ok(());
        }
        return Err(LoadError::Relocation);
    };
    if stride != RELA_ENTRY_SIZE || size % stride != 0 {
        return Err(LoadError::Relocation);
    }
    let end = offset.checked_add(size).ok_or(LoadError::Relocation)?;
    if end > bytes.len() {
        return Err(LoadError::Relocation);
    }

    for entry in (offset..end).step_by(stride) {
        let r_offset = u64_at(bytes, entry).ok_or(LoadError::Relocation)? as usize;
        let r_info = u64_at(bytes, entry + 8).ok_or(LoadError::Relocation)?;
        let addend = i64::from_le_bytes(
            bytes
                .get(entry + 16..entry + 24)
                .ok_or(LoadError::Relocation)?
                .try_into()
                .map_err(|_| LoadError::Relocation)?,
        );
        if r_info as u32 != kind {
            return Err(LoadError::Relocation);
        }
        // `r_offset` is the link-time virtual address of the pointer slot.
        // Map it back to a file offset through the same LOAD the program will
        // be mapped from, so a header whose file and virtual addresses differ
        // still gets the fixup in the byte the program will read.
        let slot = file_offset_for_linked_address(
            bytes,
            e_phoff,
            e_phentsize,
            e_phnum,
            r_offset,
            core::mem::size_of::<u64>(),
        )
        .ok_or(LoadError::Relocation)?;
        let target = (addend as i128) + (delta as i128);
        if target < 0 || target > usize::MAX as i128 {
            return Err(LoadError::Relocation);
        }
        let target = target as usize;
        if !is_user_range(target, core::mem::size_of::<u64>()) {
            return Err(LoadError::Relocation);
        }
        bytes[slot..slot + core::mem::size_of::<u64>()]
            .copy_from_slice(&(target as u64).to_le_bytes());
    }
    Ok(())
}

/// Find the file offset that backs `length` bytes at a link-time `address`.
fn file_offset_for_linked_address(
    bytes: &[u8],
    e_phoff: usize,
    e_phentsize: usize,
    e_phnum: usize,
    address: usize,
    length: usize,
) -> Option<usize> {
    let end = address.checked_add(length)?;
    for header in 0..e_phnum {
        let at = e_phoff.checked_add(header.checked_mul(PROGRAM_HEADER_SIZE)?)?;
        if e_phentsize != PROGRAM_HEADER_SIZE || u32_at(bytes, at)? != PT_LOAD {
            continue;
        }
        let file_offset = u64_at(bytes, at + 8)? as usize;
        let vaddr = u64_at(bytes, at + 16)? as usize;
        let file_size = u64_at(bytes, at + 32)? as usize;
        if address >= vaddr && end <= vaddr.checked_add(file_size)? {
            let slot = file_offset.checked_add(address - vaddr)?;
            let slot_end = slot.checked_add(length)?;
            return (slot_end <= bytes.len()).then_some(slot);
        }
    }
    None
}

/// The lowest `PT_LOAD` vaddr in an ELF, without validating the whole image.
fn lowest_segment_base(bytes: &[u8]) -> Option<usize> {
    let e_phoff = u64_at(bytes, 32)? as usize;
    let e_phentsize = u16_at(bytes, 54)? as usize;
    let e_phnum = u16_at(bytes, 56)? as usize;
    if e_phentsize != PROGRAM_HEADER_SIZE || e_phnum == 0 {
        return None;
    }
    let mut lowest = None;
    for header in 0..e_phnum {
        let at = e_phoff.checked_add(header.checked_mul(PROGRAM_HEADER_SIZE)?)?;
        let p_type = u32_at(bytes, at)?;
        if p_type != PT_LOAD {
            continue;
        }
        let vaddr = u64_at(bytes, at + 16)? as usize;
        lowest = Some(lowest.map_or(vaddr, |current: usize| current.min(vaddr)));
    }
    lowest
}

fn load_inner(
    bytes: &[u8],
    expected_machine: u16,
    delta: usize,
    policy: Policy,
) -> Result<Image, LoadError> {
    if bytes.len() < HEADER_SIZE {
        return Err(LoadError::TooShort);
    }
    if bytes[..4] != MAGIC {
        return Err(LoadError::BadMagic);
    }
    if bytes[4] != CLASS_ELF64 {
        return Err(LoadError::NotElf64);
    }
    if bytes[5] != DATA_LITTLE_ENDIAN {
        return Err(LoadError::BadEndian);
    }
    let e_type = u16_at(bytes, 16).ok_or(LoadError::TooShort)?;
    let e_machine = u16_at(bytes, 18).ok_or(LoadError::TooShort)?;
    // ET_EXEC is the fixed-base shape.  ET_DYN is accepted because its
    // relative fixups, if any, have already been applied by `load_relocated`
    // before this function was called; a DYN image with no dynamic section
    // needs none, and rust-lld emits exactly that for a ring-3 program.  A
    // file asking for any other relocation was refused by that fixup pass,
    // so the bytes the mapping sees here are the whole truth.
    let allow_dynamic = e_type == ET_DYN;
    if e_type != ET_EXEC && !allow_dynamic {
        return Err(LoadError::NotExecutable);
    }
    if e_machine != expected_machine {
        return Err(LoadError::WrongMachine);
    }
    let entry = (u64_at(bytes, 24).ok_or(LoadError::TooShort)? as usize)
        .checked_add(delta)
        .ok_or(LoadError::BadSegment)?;
    let e_phoff = u64_at(bytes, 32).ok_or(LoadError::TooShort)? as usize;
    let e_phentsize = u16_at(bytes, 54).ok_or(LoadError::TooShort)? as usize;
    let e_phnum = u16_at(bytes, 56).ok_or(LoadError::TooShort)? as usize;

    if e_phentsize != PROGRAM_HEADER_SIZE || e_phnum == 0 {
        return Err(LoadError::BadProgramHeaders);
    }
    let table_end = e_phoff
        .checked_add(
            e_phnum
                .checked_mul(PROGRAM_HEADER_SIZE)
                .ok_or(LoadError::BadProgramHeaders)?,
        )
        .ok_or(LoadError::BadProgramHeaders)?;
    if table_end > bytes.len() {
        return Err(LoadError::BadProgramHeaders);
    }

    let mut image = Image {
        entry,
        segments: [Segment {
            virtual_address: 0,
            file_offset: 0,
            file_size: 0,
            memory_size: 0,
            writable: false,
            executable: false,
        }; MAX_SEGMENTS],
        segment_count: 0,
        program_headers: 0,
        program_header_count: e_phnum,
    };

    for header in 0..e_phnum {
        let Some((mut segment, flags)) = segment_at(bytes, e_phoff + header * PROGRAM_HEADER_SIZE)
        else {
            continue;
        };
        // The relocation is applied before validation so the window check
        // sees the address the segment will actually be mapped at, not the
        // link-time one below the window.
        segment.virtual_address = segment
            .virtual_address
            .checked_add(delta)
            .ok_or(LoadError::BadSegment)?;
        if image.segment_count == MAX_SEGMENTS {
            return Err(LoadError::TooManySegments);
        }
        let segment = checked(segment, flags, bytes, policy)?;
        // Segments arrive in file order and must not overlap: an image whose
        // segments overlap is one whose bytes mean two things, and a mapping
        // loop would map the last one over the first.
        if image.segments[..image.segment_count]
            .iter()
            .any(|mapped| overlaps(mapped, &segment))
        {
            return Err(LoadError::BadSegment);
        }
        image.segments[image.segment_count] = segment;
        image.segment_count += 1;
    }

    if image.segment_count == 0 {
        return Err(LoadError::BadProgramHeaders);
    }
    // The table's address in the mapped image: the LOAD whose file bytes
    // hold it, at the same distance from that segment's start.
    image.program_headers = image
        .segments()
        .iter()
        .find(|segment| {
            e_phoff >= segment.file_offset && table_end <= segment.file_offset + segment.file_size
        })
        .map_or(0, |segment| {
            segment.virtual_address + (e_phoff - segment.file_offset)
        });

    // A DYN image's honesty check, after the LOADs are known.  A segment whose
    // bytes a mapped LOAD **carries** is dead data: nothing reads it, no
    // relocation is processed, and the loader maps it the way it maps any
    // other byte.  A segment *outside* every mapped LOAD names machinery this
    // loader does not have: relocation processing or another program to load
    // the file, and that is a refusal, by name.
    //
    // INTERP is carried by the contest runner's own ELF.  That string names an
    // interpreter the program never consults, so a relocated (contest) image
    // carries it harmlessly; the native exec path still refuses INTERP, where
    // it would mean a genuine dynamically-linked file this loader cannot fix
    // up.  Either way the bytes must lie inside a mapped LOAD, or the program
    // would read its interpreter name out of an unmapped hole.
    //
    // Both sums are checked, and both had to be.  `at` is `e_phoff + header *
    // size`, which the table-end test above already bounds, but `p_offset +
    // p_filesz` is read straight out of a header **before** `checked` sees the
    // segment, so nothing has vouched for it: a dynamic header naming
    // `u64::MAX` panics a debug kernel here and wraps in a release one, and the
    // wrapped number is what the containment test would then judge.
    for header in 0..e_phnum {
        let at = e_phoff
            .checked_add(
                header
                    .checked_mul(PROGRAM_HEADER_SIZE)
                    .ok_or(LoadError::BadProgramHeaders)?,
            )
            .ok_or(LoadError::BadProgramHeaders)?;
        let p_type = u32_at(bytes, at).ok_or(LoadError::BadProgramHeaders)?;
        if p_type != PT_DYNAMIC && p_type != PT_INTERP {
            continue;
        }
        let p_offset = u64_at(bytes, at + 8).ok_or(LoadError::BadProgramHeaders)? as usize;
        let p_filesz = u64_at(bytes, at + 32).ok_or(LoadError::BadProgramHeaders)? as usize;
        let Some(segment_end) = p_offset.checked_add(p_filesz) else {
            return Err(LoadError::NotExecutable);
        };
        // Native exec still refuses an interpreter; only the relocated contest
        // path allows one, and only when its bytes are carried by a LOAD.
        if p_type == PT_INTERP && !policy.allow_interpreter {
            return Err(LoadError::NotExecutable);
        }
        if !image.segments().iter().any(|segment| {
            let start = segment.file_offset;
            // `checked` admitted this segment, so its own sum did not
            // overflow; the addition is safe here for that reason.
            let end = start + segment.file_size;
            p_offset >= start && segment_end <= end
        }) {
            return Err(LoadError::NotExecutable);
        }
    }

    // The entry must be inside executable code the loader is about to map: an
    // entry anywhere else is an address the program can never fetch from, and
    // the boot would learn it as a fault far from the cause.
    //
    // The range's end is a plain addition because `checked` admitted every
    // segment here and its window test is what proves `vaddr + memsz` does not
    // wrap.  A `checked_add` that fell back to "not inside" would say the same
    // thing twice and read as if the earlier check could not be trusted.
    let inside_code = image.segments().iter().any(|segment| {
        segment.executable
            && (segment.virtual_address..segment.virtual_address + segment.memory_size)
                .contains(&image.entry)
    });
    if !inside_code {
        return Err(LoadError::EntryOutsideCode);
    }

    Ok(image)
}

#[cfg(test)]
mod tests {
    use super::LoadError;
    use super::MAX_IMAGE_BYTES;
    use super::MAX_SEGMENTS;
    use super::load;
    use super::pages;
    use alloc::vec;
    use alloc::vec::Vec;
    use paging::PAGE_SIZE;

    /// A machine the tests present as "the machine this build is for".
    const MACHINE: u16 = 62;

    /// One PT_LOAD segment's description, as [`elf`] encodes it.
    struct SegmentSpec {
        vaddr: u64,
        offset: u64,
        filesz: u64,
        memsz: u64,
        flags: u32,
    }

    const FLAG_X: u32 = 1;
    const FLAG_W: u32 = 2;
    const FLAG_R: u32 = 4;

    /// The file offset past the header block: a real linker's segments begin
    /// after the ELF header and the program-header table, and offset 0 would
    /// put a segment's bytes over the magic itself.
    const FIRST_OFFSET: u64 = 0x1000;

    /// Build a minimal ELF64 image: a header, one program header per segment,
    /// and whatever of the segments' file bytes the file is long enough to
    /// hold.
    fn elf(machine: u16, entry: u64, segments: &[SegmentSpec]) -> Vec<u8> {
        // The file is as long as its longest segment needs: a real file carries
        // its segments' bytes.  The one truncated-file test shortens the
        // finished image explicitly rather than this helper guessing.
        let header_end = 64 + segments.len() * 56;
        let data_end = segments
            .iter()
            .map(|segment| segment.offset as usize + segment.filesz as usize)
            .max()
            .unwrap_or(header_end);
        let mut bytes = vec![0u8; header_end.max(data_end)];
        bytes[..4].copy_from_slice(&[0x7F, b'E', b'L', b'F']);
        bytes[4] = 2; // class: ELF64
        bytes[5] = 1; // data: little-endian
        bytes[16..18].copy_from_slice(&2u16.to_le_bytes()); // e_type: ET_EXEC
        bytes[18..20].copy_from_slice(&machine.to_le_bytes());
        bytes[24..32].copy_from_slice(&entry.to_le_bytes()); // e_entry
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
        bytes[56..58].copy_from_slice(&(segments.len() as u16).to_le_bytes()); // e_phnum

        for (index, segment) in segments.iter().enumerate() {
            let at = 64 + index * 56;
            bytes[at..at + 4].copy_from_slice(&1u32.to_le_bytes()); // p_type: PT_LOAD
            bytes[at + 4..at + 8].copy_from_slice(&segment.flags.to_le_bytes());
            bytes[at + 8..at + 16].copy_from_slice(&segment.offset.to_le_bytes());
            bytes[at + 16..at + 24].copy_from_slice(&segment.vaddr.to_le_bytes());
            bytes[at + 32..at + 40].copy_from_slice(&segment.filesz.to_le_bytes());
            bytes[at + 40..at + 48].copy_from_slice(&segment.memsz.to_le_bytes());
            // The segment's file bytes, distinguishable by segment so a mix-up
            // is visible.
            for offset in 0..segment.filesz as usize {
                let at = segment.offset as usize + offset;
                bytes[at] = (index as u8).wrapping_add(0x40);
            }
        }
        bytes
    }

    /// The ordinary image: one executable segment at the base, page-aligned.
    fn good_image() -> Vec<u8> {
        elf(
            MACHINE,
            0x8040000008,
            &[SegmentSpec {
                vaddr: 0x8040000000,
                offset: FIRST_OFFSET,
                filesz: 0x1000,
                memsz: 0x1000,
                flags: FLAG_R | FLAG_X,
            }],
        )
    }

    #[test]
    fn an_ordinary_image_loads_with_its_entry_and_segment() {
        let image = load(&good_image(), MACHINE).expect("the ordinary image loads");
        assert_eq!(image.entry, 0x8040000008);
        assert_eq!(image.segment_count, 1);
        let segment = image.segments()[0];
        assert_eq!(segment.virtual_address, 0x8040000000);
        assert_eq!(segment.file_offset, FIRST_OFFSET as usize);
        assert_eq!(segment.file_size, 0x1000);
        assert_eq!(segment.memory_size, 0x1000);
        assert!(segment.executable);
        assert!(!segment.writable);
    }

    #[test]
    fn a_bss_segment_loads_with_memory_past_the_file() {
        let image = load(
            &elf(
                MACHINE,
                0x8040000008,
                &[
                    SegmentSpec {
                        vaddr: 0x8040000000,
                        offset: FIRST_OFFSET,
                        filesz: 0x1000,
                        memsz: 0x1000,
                        flags: FLAG_R | FLAG_X,
                    },
                    SegmentSpec {
                        vaddr: 0x8040001000,
                        offset: 0x2000,
                        filesz: 0x100,
                        memsz: 0x2000,
                        flags: FLAG_R | FLAG_W,
                    },
                ],
            ),
            MACHINE,
        )
        .expect("two segments load");
        assert_eq!(image.segment_count, 2);
        let data = image.segments()[1];
        assert!(data.writable);
        assert!(!data.executable);
        assert_eq!(data.file_size, 0x100);
        assert_eq!(data.memory_size, 0x2000, "the BSS is the zero-fill");
    }

    #[test]
    fn every_truncation_and_wrong_field_is_refused_by_name() {
        let good = good_image();

        let mut short = good.clone();
        short.truncate(32);
        assert_eq!(load(&short, MACHINE), Err(LoadError::TooShort));

        let mut magic = good.clone();
        magic[0] = 0x00;
        assert_eq!(load(&magic, MACHINE), Err(LoadError::BadMagic));

        let mut class = good.clone();
        class[4] = 1; // ELF32
        assert_eq!(load(&class, MACHINE), Err(LoadError::NotElf64));

        let mut endian = good.clone();
        endian[5] = 2; // big-endian
        assert_eq!(load(&endian, MACHINE), Err(LoadError::BadEndian));

        let mut core = good.clone();
        core[16..18].copy_from_slice(&4u16.to_le_bytes()); // ET_CORE
        assert_eq!(load(&core, MACHINE), Err(LoadError::NotExecutable));

        // ET_DYN with a dynamic segment *outside* every mapped segment: the
        // file expects relocation processing, which no loader here performs.
        // (A dynamic segment a LOAD carries is dead data, and loads, the real
        // linker's own shape.)
        let mut dynamic = elf(
            MACHINE,
            0x8040000008,
            &[SegmentSpec {
                vaddr: 0x8040000000,
                offset: FIRST_OFFSET,
                filesz: 0x1000,
                memsz: 0x1000,
                flags: FLAG_R | FLAG_X,
            }],
        );
        dynamic[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        // A second program header, PT_DYNAMIC at an offset no LOAD covers.
        dynamic[120..124].copy_from_slice(&2u32.to_le_bytes());
        dynamic[128..136].copy_from_slice(&0xF000u64.to_le_bytes()); // p_offset
        dynamic[160..168].copy_from_slice(&0x100u64.to_le_bytes()); // p_filesz
        dynamic[56..58].copy_from_slice(&2u16.to_le_bytes()); // e_phnum: 2
        assert_eq!(load(&dynamic, MACHINE), Err(LoadError::NotExecutable));

        let mut machine = good.clone();
        machine[18..20].copy_from_slice(&183u16.to_le_bytes());
        assert_eq!(load(&machine, MACHINE), Err(LoadError::WrongMachine));

        let mut phentsize = good.clone();
        phentsize[54..56].copy_from_slice(&64u16.to_le_bytes());
        assert_eq!(load(&phentsize, MACHINE), Err(LoadError::BadProgramHeaders));

        let mut phnum = good.clone();
        phnum[56..58].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(load(&phnum, MACHINE), Err(LoadError::BadProgramHeaders));

        // A program-header table whose end runs past the file.
        let mut phoff = good.clone();
        phoff[32..40].copy_from_slice(&0xFFFF_0000u64.to_le_bytes());
        assert_eq!(load(&phoff, MACHINE), Err(LoadError::BadProgramHeaders));

        // No PT_LOAD at all: the type field is the segment's own.
        let mut no_load = good.clone();
        no_load[64..68].copy_from_slice(&6u32.to_le_bytes()); // PT_PHDR
        assert_eq!(load(&no_load, MACHINE), Err(LoadError::BadProgramHeaders));
    }

    /// A contest image's interpreter bytes, carried by a LOAD, pass only the
    /// relocated path.
    ///
    /// The runner's `brk` and friends are ET_DYN linked at zero, with a
    /// `PT_INTERP` whose string lives inside the first LOAD and a DYNAMIC table
    /// that asks for no relocations.  The native exec path must still refuse
    /// that shape (a genuine dynamic file needs a loader this kernel lacks),
    /// while the contest path accepts it because nothing reads the string
    /// after entry.  One file, two answers, one flag: the distinction is the
    /// whole of this change.
    #[test]
    fn a_carried_interpreter_passes_only_the_relocated_path() {
        // Link inside the user window so the segment checks pass and the
        // interpreter is the only reason a native load could refuse.
        let linked = crate::address_space::USER_BASE + 0x1000;
        // Two headers: a real LOAD carrying program bytes from FIRST_OFFSET,
        // and a PT_INTERP whose bytes sit inside that LOAD's file range.
        let mut image = elf(
            MACHINE,
            linked as u64,
            &[SegmentSpec {
                vaddr: linked as u64,
                offset: FIRST_OFFSET,
                filesz: 0x1000,
                memsz: 0x1000,
                flags: FLAG_R | FLAG_X,
            }],
        );
        image[16..18].copy_from_slice(&3u16.to_le_bytes()); // e_type: ET_DYN
        // Second header, at 64 + 56.  Its p_offset names a slice inside the
        // LOAD's file range [FIRST_OFFSET, FIRST_OFFSET + 0x1000).
        let at = 64 + 56;
        image[at..at + 4].copy_from_slice(&3u32.to_le_bytes()); // p_type: PT_INTERP
        image[at + 8..at + 16].copy_from_slice(&(FIRST_OFFSET + 0x10).to_le_bytes());
        image[at + 32..at + 40].copy_from_slice(&0x20u64.to_le_bytes()); // p_filesz
        image[56..58].copy_from_slice(&2u16.to_le_bytes()); // e_phnum: 2

        // Native exec refuses it: an interpreter means a file that wants a
        // loader this path cannot supply.
        assert_eq!(load(&image, MACHINE), Err(LoadError::NotExecutable));

        // The contest path relocates it and lets the carried interpreter
        // through.  lowest PT_LOAD vaddr is `linked`, so a target base one
        // window up shifts it by a page-aligned delta.
        let base = crate::address_space::USER_BASE + crate::address_space::USER_WINDOW;
        let loaded = super::load_relocated(&mut image, MACHINE, base)
            .expect("the contest path carries its interpreter");
        assert_eq!(loaded.segment_count, 1);
        assert_eq!(loaded.entry, base, "the entry moved with the segment");

        // The same interpreter outside every LOAD is still refused: a string
        // the loader would map out of an unmapped hole.
        let mut outside = image.clone();
        outside[at + 8..at + 16].copy_from_slice(&0xF000u64.to_le_bytes());
        assert_eq!(
            super::load_relocated(&mut outside, MACHINE, base),
            Err(LoadError::NotExecutable)
        );
    }

    /// A single writable-executable LOAD passes only the contest policy.
    ///
    /// Most runner programs (`write`, `fork`, and so on) have no data worth a
    /// separate segment, so their toolchain emits one RWE LOAD.  Native exec
    /// refuses that as W^X; the contest path accepts it because the bytes are
    /// runner-supplied and no other segment grants the page.  Same bytes, two
    /// answers, one policy flag.
    #[test]
    fn a_writable_executable_load_passes_only_the_contest_policy() {
        let linked = crate::address_space::USER_BASE + 0x1000;
        let mut image = elf(
            MACHINE,
            linked as u64,
            &[SegmentSpec {
                vaddr: linked as u64,
                offset: FIRST_OFFSET,
                filesz: 0x1000,
                memsz: 0x1000,
                flags: FLAG_R | FLAG_W | FLAG_X,
            }],
        );
        assert_eq!(load(&image, MACHINE), Err(LoadError::BadSegment));

        let base = crate::address_space::USER_BASE + crate::address_space::USER_WINDOW;
        let loaded = super::load_relocated(&mut image, MACHINE, base)
            .expect("the contest policy admits one RWE LOAD");
        assert_eq!(loaded.segment_count, 1);
        assert!(loaded.segments()[0].writable && loaded.segments()[0].executable);
    }

    /// A LoongArch contest program is a PIE: its string pointer is stored as
    /// a link-time address and needs the same delta as its segments.
    #[test]
    fn a_relocated_contest_image_applies_relative_relocations() {
        let machine = 258; // EM_LOONGARCH
        let base = crate::address_space::USER_BASE + 0x1000;
        let mut image = elf(
            machine,
            0x1000,
            &[SegmentSpec {
                vaddr: 0,
                offset: FIRST_OFFSET,
                filesz: 0x3000,
                memsz: 0x3000,
                flags: FLAG_R | FLAG_W | FLAG_X,
            }],
        );
        image[16..18].copy_from_slice(&3u16.to_le_bytes()); // e_type: ET_DYN

        // A PT_DYNAMIC carried by the LOAD.  Its three tags name a single
        // `Elf64_Rela` at file offset 0x2100.
        let dynamic_header = 64 + 56;
        image[dynamic_header..dynamic_header + 4].copy_from_slice(&2u32.to_le_bytes());
        image[dynamic_header + 8..dynamic_header + 16].copy_from_slice(&0x2000u64.to_le_bytes());
        // The LOAD's file offset is 0x1000 while its vaddr is 0, so file
        // offset 0x2000 is virtual address 0x1000.
        image[dynamic_header + 16..dynamic_header + 24].copy_from_slice(&0x1000u64.to_le_bytes());
        image[dynamic_header + 32..dynamic_header + 40].copy_from_slice(&0x30u64.to_le_bytes());
        image[dynamic_header + 40..dynamic_header + 48].copy_from_slice(&0x30u64.to_le_bytes());
        image[dynamic_header + 4..dynamic_header + 8].copy_from_slice(&6u32.to_le_bytes());
        image[56..58].copy_from_slice(&2u16.to_le_bytes()); // e_phnum: 2

        for (index, (tag, value)) in [(7u64, 0x2100u64), (8, 24), (9, 24), (0, 0)]
            .into_iter()
            .enumerate()
        {
            let at = 0x2000 + index * 16;
            image[at..at + 8].copy_from_slice(&tag.to_le_bytes());
            image[at + 8..at + 16].copy_from_slice(&value.to_le_bytes());
        }
        // r_offset = 0x1200 (file offset 0x2200), r_info = R_LARCH_RELATIVE,
        // r_addend = 0x2300.
        image[0x2100..0x2108].copy_from_slice(&0x1200u64.to_le_bytes());
        image[0x2108..0x2110].copy_from_slice(&3u64.to_le_bytes());
        image[0x2110..0x2118].copy_from_slice(&0x2300u64.to_le_bytes());

        let loaded = super::load_relocated(&mut image, machine, base)
            .expect("a relative relocation is a fixup this loader applies");
        let patched = u64::from_le_bytes(image[0x2200..0x2208].try_into().unwrap());
        assert_eq!(patched as usize, base + 0x2300);
        assert_eq!(loaded.entry, base + 0x1000);
    }

    /// A PIE with one `PT_DYNAMIC` holding exactly the tags given.
    ///
    /// One RWE LOAD covers file offsets 0x1000..0x4000 at virtual address
    /// zero; the dynamic array is at file offset 0x2000 (virtual 0x1000).
    fn pie_with_dynamic(tags: &[(u64, u64)]) -> Vec<u8> {
        let mut image = elf(
            258,
            0x1000,
            &[SegmentSpec {
                vaddr: 0,
                offset: FIRST_OFFSET,
                filesz: 0x3000,
                memsz: 0x3000,
                flags: FLAG_R | FLAG_W | FLAG_X,
            }],
        );
        image[16..18].copy_from_slice(&3u16.to_le_bytes()); // e_type: ET_DYN
        let dynamic_header = 64 + 56;
        let size = (tags.len() * 16) as u64;
        image[dynamic_header..dynamic_header + 4].copy_from_slice(&2u32.to_le_bytes());
        image[dynamic_header + 8..dynamic_header + 16].copy_from_slice(&0x2000u64.to_le_bytes());
        image[dynamic_header + 16..dynamic_header + 24].copy_from_slice(&0x1000u64.to_le_bytes());
        image[dynamic_header + 32..dynamic_header + 40].copy_from_slice(&size.to_le_bytes());
        image[dynamic_header + 40..dynamic_header + 48].copy_from_slice(&size.to_le_bytes());
        image[dynamic_header + 4..dynamic_header + 8].copy_from_slice(&6u32.to_le_bytes());
        image[56..58].copy_from_slice(&2u16.to_le_bytes()); // e_phnum: 2
        for (index, (tag, value)) in tags.iter().enumerate() {
            let at = 0x2000 + index * 16;
            image[at..at + 8].copy_from_slice(&tag.to_le_bytes());
            image[at + 8..at + 16].copy_from_slice(&value.to_le_bytes());
        }
        image
    }

    /// A dynamic segment that names a relocation table this loader does not
    /// apply is refused, not mistaken for a static file.
    ///
    /// Each tag below names `REL`, PLT or `RELR` fixups beside the `RELA`
    /// table this loader understands.  Skipping them would leave the pointers
    /// they name unfixed and map the program as if it carried no fixups at
    /// all.
    #[test]
    fn a_dynamic_relocation_table_other_than_rela_is_refused() {
        let base = crate::address_space::USER_BASE + 0x1000;
        for (tag, value) in [
            (2u64, 0x10u64), // DT_PLTRELSZ
            (17, 0x2100),    // DT_REL
            (18, 0x10),      // DT_RELSZ
            (19, 0x10),      // DT_RELENT
            (20, 0x11),      // DT_PLTREL
            (23, 0x2100),    // DT_JMPREL
            (35, 0x10),      // DT_RELRSZ
            (36, 0x2100),    // DT_RELR
            (37, 0x10),      // DT_RELRENT
        ] {
            let mut image = pie_with_dynamic(&[(tag, value), (7, 0x2100), (8, 0), (9, 24), (0, 0)]);
            assert_eq!(
                super::load_relocated(&mut image, 258, base),
                Err(LoadError::Relocation),
                "tag {tag} names a relocation table this loader cannot apply"
            );
        }
    }

    #[test]
    fn the_machine_check_is_the_callers_answer_not_the_loaders() {
        // The same bytes load when the caller expects the machine they name:
        // the loader has no machine of its own to be right about.
        let image = elf(
            183,
            0x8040000008,
            &[SegmentSpec {
                vaddr: 0x8040000000,
                offset: FIRST_OFFSET,
                filesz: 0x1000,
                memsz: 0x1000,
                flags: FLAG_R | FLAG_X,
            }],
        );
        assert!(load(&image, 183).is_ok(), "the expected machine loads");
        assert_eq!(load(&image, 62), Err(LoadError::WrongMachine));
    }

    #[test]
    fn segments_the_loader_will_not_map_are_refused_by_name() {
        // Misaligned virtual address.
        assert_eq!(
            load(
                &elf(
                    MACHINE,
                    0x8040000008,
                    &[SegmentSpec {
                        vaddr: 0x8040000001,
                        offset: FIRST_OFFSET,
                        filesz: 0x1000,
                        memsz: 0x1000,
                        flags: FLAG_R | FLAG_X,
                    }],
                ),
                MACHINE,
            ),
            Err(LoadError::BadSegment),
            "the entry check never runs: the segment refuses first"
        );

        // Writable and executable: the one permission pair a kernel refuses.
        assert_eq!(
            load(
                &elf(
                    MACHINE,
                    0x8040000008,
                    &[SegmentSpec {
                        vaddr: 0x8040000000,
                        offset: FIRST_OFFSET,
                        filesz: 0x1000,
                        memsz: 0x1000,
                        flags: FLAG_R | FLAG_W | FLAG_X,
                    }],
                ),
                MACHINE,
            ),
            Err(LoadError::BadSegment),
            "W^X is the policy"
        );

        // No read permission.
        assert_eq!(
            load(
                &elf(
                    MACHINE,
                    0x8040000008,
                    &[SegmentSpec {
                        vaddr: 0x8040000000,
                        offset: FIRST_OFFSET,
                        filesz: 0x1000,
                        memsz: 0x1000,
                        flags: FLAG_X,
                    }],
                ),
                MACHINE,
            ),
            Err(LoadError::BadSegment)
        );

        // File bytes past the file's own end: the file is shortened after the
        // image is built, which is what a truncated read delivers.
        let mut truncated = elf(
            MACHINE,
            0x8040000008,
            &[SegmentSpec {
                vaddr: 0x8040000000,
                offset: FIRST_OFFSET,
                filesz: 0x4000,
                memsz: 0x4000,
                flags: FLAG_R | FLAG_X,
            }],
        );
        truncated.truncate(0x2000);
        assert_eq!(load(&truncated, MACHINE), Err(LoadError::BadSegment));

        // Beyond the user window: the loader maps into one window and nowhere
        // else.
        assert_eq!(
            load(
                &elf(
                    MACHINE,
                    0x8084000008,
                    &[SegmentSpec {
                        vaddr: 0x1_0000_0000_0000,
                        offset: FIRST_OFFSET,
                        filesz: 0x1000,
                        memsz: 0x1000,
                        flags: FLAG_R | FLAG_X,
                    }],
                ),
                MACHINE,
            ),
            Err(LoadError::BadSegment)
        );

        // memsz smaller than filesz: the file carries bytes memory does not
        // hold.
        assert_eq!(
            load(
                &elf(
                    MACHINE,
                    0x8040000008,
                    &[SegmentSpec {
                        vaddr: 0x8040000000,
                        offset: FIRST_OFFSET,
                        filesz: 0x2000,
                        memsz: 0x1000,
                        flags: FLAG_R | FLAG_X,
                    }],
                ),
                MACHINE,
            ),
            Err(LoadError::BadSegment)
        );

        // Two segments whose pages overlap.
        let overlap = elf(
            MACHINE,
            0x8040000008,
            &[
                SegmentSpec {
                    vaddr: 0x8040000000,
                    offset: FIRST_OFFSET,
                    filesz: 0x2000,
                    memsz: 0x2000,
                    flags: FLAG_R | FLAG_X,
                },
                SegmentSpec {
                    vaddr: 0x8040001000,
                    offset: 0x2000,
                    filesz: 0x1000,
                    memsz: 0x1000,
                    flags: FLAG_R | FLAG_W,
                },
            ],
        );
        assert_eq!(load(&overlap, MACHINE), Err(LoadError::BadSegment));
    }

    #[test]
    fn a_congruent_segment_loads_where_a_stranger_is_refused() {
        // The shape a real linker emits: file offset and vaddr agree *within*
        // the page (0x78 ≡ 0x78) without either being page-aligned.  The first
        // page's bytes begin 0x78 bytes into the frame, which is exactly what
        // the congruence check is for.
        let image = load(
            &elf(
                MACHINE,
                0x8040000078,
                &[SegmentSpec {
                    vaddr: 0x8040000078,
                    offset: 0x1078,
                    filesz: 0x1000,
                    memsz: 0x1000,
                    flags: FLAG_R | FLAG_X,
                }],
            ),
            MACHINE,
        )
        .expect("a congruent segment loads");
        assert_eq!(image.segments()[0].virtual_address, 0x8040000078);

        // The same shape broken: the offset moved by one page *and one byte*,
        // so the two no longer agree within the page, the file's bytes would
        // land one byte off.
        assert_eq!(
            load(
                &elf(
                    MACHINE,
                    0x8040000078,
                    &[SegmentSpec {
                        vaddr: 0x8040000078,
                        offset: 0x2079,
                        filesz: 0x1000,
                        memsz: 0x1000,
                        flags: FLAG_R | FLAG_X,
                    }],
                ),
                MACHINE,
            ),
            Err(LoadError::BadSegment)
        );
    }

    #[test]
    fn the_page_plan_slices_a_congruent_segment_honestly() {
        // The x86_64 linker's own shape: text at ...078, one page's head holds
        // the file's bytes and the second page finishes them.
        let image = load(
            &elf(
                MACHINE,
                0x8040000078,
                &[SegmentSpec {
                    vaddr: 0x8040000078,
                    offset: 0x1078,
                    filesz: 0xf96,
                    memsz: 0xf96,
                    flags: FLAG_R | FLAG_X,
                }],
            ),
            MACHINE,
        )
        .expect("the congruent image loads");
        let pages: alloc::vec::Vec<_> = crate::loader::pages(&image.segments()[0]).collect();
        assert_eq!(pages.len(), 2, "0x78 + 0xf96 spans two pages");
        assert_eq!(pages[0].virtual_address, 0x8040000000);
        assert_eq!(pages[0].file_offset, 0x1078);
        assert_eq!(
            pages[0].copy_len,
            0x1000 - 0x78,
            "the head page ends mid-file"
        );
        assert_eq!(pages[0].frame_offset, 0x78, "the bytes land mid-frame");
        assert_eq!(pages[1].virtual_address, 0x8040001000);
        assert_eq!(
            pages[1].copy_len,
            0xf96 - (0x1000 - 0x78),
            "the tail finishes it"
        );

        // A BSS segment: the file's bytes end inside the second page, and the
        // rest is the zero-fill the pool's frames already carry.
        let image = load(
            &elf(
                MACHINE,
                0x8040000008,
                &[
                    SegmentSpec {
                        vaddr: 0x8040000000,
                        offset: FIRST_OFFSET,
                        filesz: 0x1000,
                        memsz: 0x1000,
                        flags: FLAG_R | FLAG_X,
                    },
                    SegmentSpec {
                        vaddr: 0x8040001000,
                        offset: 0x2000,
                        filesz: 0x100,
                        memsz: 0x2000,
                        flags: FLAG_R | FLAG_W,
                    },
                ],
            ),
            MACHINE,
        )
        .expect("the bss image loads");
        let pages: alloc::vec::Vec<_> = crate::loader::pages(&image.segments()[1]).collect();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].copy_len, 0x100, "the file's bytes");
        assert_eq!(pages[1].copy_len, 0, "pure BSS: nothing to copy");
        assert_eq!(pages[1].virtual_address, 0x8040002000);
    }

    #[test]
    fn the_entry_must_be_inside_executable_code() {
        // The entry in a writable segment: data, not code.
        let entry_in_data = elf(
            MACHINE,
            0x8040001000,
            &[
                SegmentSpec {
                    vaddr: 0x8040000000,
                    offset: FIRST_OFFSET,
                    filesz: 0x1000,
                    memsz: 0x1000,
                    flags: FLAG_R | FLAG_X,
                },
                SegmentSpec {
                    vaddr: 0x8040001000,
                    offset: 0x2000,
                    filesz: 0x1000,
                    memsz: 0x1000,
                    flags: FLAG_R | FLAG_W,
                },
            ],
        );
        assert_eq!(
            load(&entry_in_data, MACHINE),
            Err(LoadError::EntryOutsideCode)
        );

        // The entry past every segment.
        let entry_outside = elf(
            MACHINE,
            0x8040003000,
            &[SegmentSpec {
                vaddr: 0x8040000000,
                offset: FIRST_OFFSET,
                filesz: 0x1000,
                memsz: 0x1000,
                flags: FLAG_R | FLAG_X,
            }],
        );
        assert_eq!(
            load(&entry_outside, MACHINE),
            Err(LoadError::EntryOutsideCode)
        );
    }

    #[test]
    fn more_segments_than_the_bound_refuse_rather_than_drop() {
        let segments: Vec<SegmentSpec> = (0..=MAX_SEGMENTS)
            .map(|index| SegmentSpec {
                vaddr: 0x8040000000 + (index as u64) * 0x1000,
                offset: FIRST_OFFSET,
                filesz: 0x1000,
                memsz: 0x1000,
                flags: FLAG_R | FLAG_X,
            })
            .collect();
        assert_eq!(
            load(&elf(MACHINE, 0x8040000008, &segments), MACHINE),
            Err(LoadError::TooManySegments),
            "one past the bound, refused whole rather than silently partial"
        );
    }

    #[test]
    fn an_image_at_the_byte_bound_yields_a_page_for_every_frame_the_space_can_hold() {
        // The regression this pins: the loader's byte bound and the space's
        // frame-record bound described the same set of pages and disagreed
        // 256 KiB admits 64 pages, and the record array held 16, so a legal
        // image was refused by a bound whose own documentation described a
        // smaller thing.  No boot had a program large enough to notice.
        //
        // One segment spanning the whole admissible file is the worst case the
        // bounds have to agree on: every page is the image's, and `exec` adds
        // one more for the stack.
        let pages_at_bound = MAX_IMAGE_BYTES / PAGE_SIZE;
        let image = elf(
            MACHINE,
            0x8040000000,
            &[SegmentSpec {
                vaddr: 0x8040000000,
                offset: FIRST_OFFSET,
                filesz: MAX_IMAGE_BYTES as u64,
                memsz: MAX_IMAGE_BYTES as u64,
                flags: FLAG_R | FLAG_X,
            }],
        );
        let loaded = load(&image, MACHINE).expect("an image at the byte bound is legal");
        let planned = loaded
            .segments()
            .iter()
            .map(|segment| pages(segment).count())
            .sum::<usize>();
        assert_eq!(
            planned, pages_at_bound,
            "every page of the largest admissible image is planned"
        );
        assert!(
            crate::address_space::space::MAX_OWNED_FRAMES > planned,
            "the space records at least the image's {planned} pages plus the stack"
        );
    }

    /// A segment whose file range overflows is refused, not wrapped and
    /// accepted.
    ///
    /// This is the loader's defect in its smallest form.  `p_offset` is a `u64`
    /// the file chooses, and the check was `file_offset + file_size > len`: in
    /// a debug build that addition panics **inside the kernel**, and in a
    /// release build it wraps, so a segment naming `u64::MAX` has a file range
    /// of a few bytes and passes.  Any ring-3 program can write such an image
    /// into the filesystem and call `ExecProcess`.
    ///
    /// The image is the ordinary one with one header field overwritten, because
    /// the test helper sizes its file from the segment it is given and would
    /// try to allocate the whole offset.  What the loader sees is exactly what
    /// a shaped file would give it.
    #[test]
    fn a_segment_whose_file_range_overflows_is_refused() {
        let mut image = good_image();
        // The first program header's `p_offset`, at 64 bytes' header block plus
        // the offset field's position inside the entry.
        //
        // The value is congruent to the segment's virtual address modulo the
        // page size, on purpose: `u64::MAX` is `-1`, which is **not** congruent
        // with `0x8040000000`'s zero, so the congruence test would refuse the
        // image first and this test would pass without ever reaching the sum.
        // A probe replacing the `checked_add` with `wrapping_add` proved
        // exactly that.
        let congruent_to_the_top = u64::MAX - (u64::MAX % 4096);
        let offset_field = 64 + 8;
        image[offset_field..offset_field + 8].copy_from_slice(&congruent_to_the_top.to_le_bytes());
        assert_eq!(
            load(&image, MACHINE),
            Err(LoadError::BadSegment),
            "a wrapping file range is a refusal, not a wrapped acceptance"
        );
    }

    /// A file size that overflows the segment's own end is refused the same
    /// way.
    ///
    /// The other half of the same pair: an offset near the top with a size
    /// beside it, so neither operand alone is absurd and only their sum is.
    #[test]
    fn a_segment_whose_file_end_overflows_is_refused() {
        let mut image = good_image();
        let offset_field = 64 + 8;
        let size_field = 64 + 32;
        image[offset_field..offset_field + 8].copy_from_slice(&(u64::MAX - 8).to_le_bytes());
        image[size_field..size_field + 8].copy_from_slice(&64u64.to_le_bytes());
        assert_eq!(
            load(&image, MACHINE),
            Err(LoadError::BadSegment),
            "the sum overflows even though neither field does"
        );
    }

    /// A dynamic header's file range is refused before any segment vouches for
    /// it.
    ///
    /// The dynamic check runs over the program headers **before** `checked`
    /// sees a segment, so its `p_offset + p_filesz` is not covered by the
    /// segment test. A `PT_DYNAMIC` entry naming `u64::MAX` would panic a debug
    /// kernel here and wrap in a release one, and the wrapped number is what
    /// the containment test would then judge.
    #[test]
    fn a_dynamic_header_whose_file_range_overflows_is_refused() {
        // Two headers: a real `PT_LOAD` and the shaped `PT_DYNAMIC`.  One
        // header alone would be refused earlier, by the "no loadable segment"
        // test, and the assertion would pass without reaching the sum this test
        // is about.
        let image = elf(
            MACHINE,
            0x8040000008,
            &[
                SegmentSpec {
                    vaddr: 0x8040000000,
                    offset: FIRST_OFFSET,
                    filesz: 0x1000,
                    memsz: 0x1000,
                    flags: FLAG_R | FLAG_X,
                },
                SegmentSpec {
                    vaddr: 0,
                    offset: 0,
                    filesz: 0,
                    memsz: 0,
                    flags: 0,
                },
            ],
        );
        let mut image = image;
        let header = 64 + 56;
        image[header..header + 4].copy_from_slice(&2u32.to_le_bytes()); // PT_DYNAMIC
        // The pair whose **sum** overflows and wraps to something inside the
        // loadable segment, which is what makes this a test of the sum: with
        // `wrapping_add` the containment test below reads the wrapped value as
        // inside and the image is accepted.  `u64::MAX` alone would be refused
        // by the containment test whether the sum was checked or not.
        image[header + 8..header + 16].copy_from_slice(&(u64::MAX - 0xFFF).to_le_bytes());
        image[header + 32..header + 40].copy_from_slice(&0x1000u64.to_le_bytes());
        assert_eq!(
            load(&image, MACHINE),
            Err(LoadError::NotExecutable),
            "a dynamic header the loader cannot bound is named as what it is"
        );
    }
}
