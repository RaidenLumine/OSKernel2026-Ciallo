//! kernel/src/scheduler/core/life.rs
//!
//! The three events in a task's life that are not a switch: it is forked, it
//! becomes another program, and its pages are released.
//!
//! A fork shares the running task's pages with a child, so the child resumes
//! at the instruction after the parent's `fork` with the parent's registers
//! and a read-only view of the parent's pages.  An exec replaces the task's
//! image with another program's and starts it from that image's first
//! instruction, keeping the task, its pid and its window.  The release is the
//! other end: pages go back at the switch that leaves the old root, with a
//! boot-end sweep remaining only as the fallback for a failed root install.

use super::Scheduler;
#[cfg(target_os = "none")]
use crate::scheduler::task::State;
#[cfg(target_os = "none")]
use crate::scheduler::task::Task;
#[cfg(target_os = "none")]
use arch::Context;

/// How many pages a Linux program's stack is given when it starts: 512 KiB.
#[cfg(target_os = "none")]
const LINUX_STACK_PAGES: usize = 128;

/// How far below the top of a Linux program's window its interpreter is
/// loaded: room for the interpreter itself, which is a few hundred KiB.
#[cfg(target_os = "none")]
const INTERPRETER_SPAN: usize = 64 * 1024 * 1024;

impl Scheduler {
    /// Fork the running task.
    ///
    /// Bare metal only: a host has no address space to copy, and a fork that
    /// answered a pid it could not give a space to would be a promise the
    /// machine cannot keep.
    ///
    /// The child is added to the end of the run queue, so a parent that forks
    /// gets its own answer before the child runs: a child that ran first would
    /// return zero before the parent had learned its pid, and a program that
    /// printed the two would show them in the wrong order.
    ///
    /// The frame is handed in rather than read from the task: the context a
    /// task holds is the one its last switch saved, from before
    /// the call that is running now.  A child resuming there would re-execute
    /// its parent's whole path from the last switch, including the `fork` that
    /// created it, and the boot showed exactly that: one fork became seven,
    /// each child forking in turn.
    ///
    /// The frame the trap path holds is the one that names the instruction
    /// **after** the call.  So that is what a child inherits, and the live
    /// frame is also where the parent's answer is written.
    #[cfg(target_os = "none")]
    pub fn fork_current(
        &mut self,
        cpu: usize,
        frame: &Context,
        child_stack: Option<usize>,
    ) -> Option<(usize, u32)> {
        let parent = self.running.get(cpu).copied().flatten()?;
        let parent_pid = self.tasks.get(parent)?.pid();
        let parent_context = *frame;

        // The parent's **process** space, shared frame by frame.  Read through
        // the pid rather than off this task: a spawned thread holds none of its
        // own, and a fork from one has to fork the space its process runs in.
        // A process with no space at all shares the kernel's, which a program
        // never has, and a fork of it would be a fork of nothing.
        //
        // The child gets a space of its own -- a copy -- and therefore becomes
        // a **new process** with one thread, which is what POSIX says a fork of
        // a threaded process does.
        //
        // Borrowed, not copied: a space owns a growable frame list, and the
        // fork reads it to decide what to share.  A copy would be a second
        // ownership of the same frames, which the pool's co-owner count would
        // then believe was two spaces when there was one.
        let holder = self.space_holder(parent_pid)?;
        let parent_space = self.tasks.get(holder)?.space.as_ref()?;

        // The pages this fork is about, read back out of the **parent's** table
        // before it is demoted.
        //
        // W^X is a property of the pages a program gets, and the fork is the
        // one path that reads a whole space out and builds another from it.
        // What made the defect possible was upstream of the fork: every page a
        // program had was mapped through a wrapper that hardcoded the execute
        // bit, so a stack or a data segment was writable **and** executable
        // before any fork happened, and the child inherited the pair.
        //
        // So the count is taken here, on the parent, and the rule requires it
        // to be zero.  Counting the child instead would count pages the fork
        // has just demoted read-only, which is zero by construction and proves
        // nothing: that was the first version of this line, and a probe that
        // restored the hardcoded execute bit still read zero.
        #[cfg(target_os = "none")]
        {
            let writable_executable = crate::address_space::writable_executable_pages(parent_space);
            arch::serial::write_str("protofire: the parent has ");
            arch::serial::write_u32(writable_executable as u32);
            arch::serial::write_str(" writable-executable page(s)\n");
        }

        // SAFETY: the parent's space is live and this boot is the only writer.
        let child_space = unsafe { crate::address_space::fork_from(parent_space) }?;

        let pid = self.next_pid;
        self.next_pid += 1;

        // The parent's identity, taken before the child exists so a lookup
        // that failed cannot leave the child root by accident.
        let parent_identity = self
            .tasks
            .iter()
            .find(|task| task.pid() == parent_pid)
            .map(|task| (task.user_id, task.group_id, task.cpu_affinity))
            .unwrap_or((
                security::token::ROOT_USER_ID,
                security::token::ROOT_GROUP_ID,
                crate::scheduler::UNPINNED_AFFINITY,
            ));

        let mut child = Task::new("child", 0, 0, child_space);
        child.identify(pid, parent_pid);
        child.lineage = self.lineage_for_child(parent_pid, pid);
        // A forked child runs the image its parent runs, so its path is the
        // parent's: the one it was built from is the one the program will
        // ask about.
        if let Some(parent) = self.tasks.iter().find(|task| task.pid() == parent_pid) {
            child.image_path = parent.image_path;
            child.image_path_len = parent.image_path_len;
        }
        // And what the calling thread set for itself: where a relative path
        // resolves, the name it goes by, and the arguments it was started
        // with.  The thread's own and not the process's first task's, because
        // the program that asks next is the one that was running.
        let template = self.tasks.get(parent)?;
        // A child speaks the ABI its parent speaks: the trap path translates
        // one number space or the other, and a fork that reset it would make
        // a Linux parent's child read its calls with the native table.
        child.abi_mode = template.abi_mode;
        child.linux_signals = template.linux_signals.inherited();
        child.current_dir = template.current_dir;
        child.current_dir_len = template.current_dir_len;
        child.process_name = template.process_name;
        child.process_name_len = template.process_name_len;
        child.arguments = template.arguments;
        child.arguments_len = template.arguments_len;
        // The child runs as its parent runs.  Nothing in this ABI changes a
        // running process's identity, so an inherited one is the only one a
        // child can have, and a `fork` that reset it to root would be a child
        // whose `GetUid` is a different answer from the process that made it.
        child.inherit_identity((parent_identity.0, parent_identity.1));
        child.inherit_affinity(parent_identity.2);
        // A fork keeps its parent's policy, as `SCHED_RESET_ON_FORK` unset
        // does.
        child.realtime = template.realtime;
        // The context, not a fresh one: the child resumes at the instruction
        // after its parent's `fork`, on the stack page the two now share.
        *child.context_mut() = parent_context;
        // A `clone` that supplied a child stack resumes on it.  The libc left
        // the child function and its argument in the first words of that stack,
        // so the `sp` this task restores must be the one the caller passed, not
        // the parent's.  An ordinary fork passes `None` and keeps the shared
        // stack it inherited above.
        if let Some(stack) = child_stack {
            arch::set_stack_pointer(child.context_mut(), stack);
        }
        // And the child's answer is zero, written into its own copy of the
        // frame.  The parent's register is untouched, so the same instruction
        // returns the pid in one process and zero in the other, which is the
        // whole of what `fork` answers.
        arch::set_return_value(child.context_mut(), 0);
        self.admit_task(child);

        // **The child starts with its parent's descriptors**, copied and owned
        // by the child.  A `fork` that handed the child nothing would make
        // every inherited descriptor a number the child could not use, and
        // because the table refuses another process's slot, the child's first
        // read of a pipe its parent opened would answer `InvalidArgument`
        // rather than data.  The copy raises each pipe end's count, so
        // end-of-file waits for **both** processes to close theirs.
        //
        // The descriptors are copied by the **caller**, outside this lock.
        // `inherit` takes the registry's lock, and a handler running under the
        // registry's lock takes this one, so doing it here would be the same
        // two locks in opposite orders on two CPUs.  The pid travels back with
        // the parent so the caller has both numbers it needs.
        Some((pid as usize, parent_pid))
    }

    /// Replace the running task's image with the file at `path`, and start it
    /// over.
    ///
    /// This is `exec`: the same task, the same pid, the same parent, running a
    /// different program from that program's first instruction.  What carries
    /// over is the **identity** and nothing else, a fresh root, the file's
    /// segments mapped at the addresses the loader accepted, a stack of the
    /// kernel's own choosing above the image, and a context built from
    /// scratch, because a program that asked to become another does not resume
    /// where it was.  The window is the loaded image's own decision now: the
    /// program was linked at a base, and the loader maps what it linked.
    ///
    /// ## The order that makes releasing the old space sound
    ///
    /// The old root is installed on the CPU serving the call when this runs,
    /// and freeing a root the machine is translating through is a fault on the
    /// next instruction.  So the new space is built first, the task is swapped
    /// onto it, and `switch_address_space` installs the new root, which on
    /// every machine is a whole-TLB flush, **before** the old space is
    /// released.  At the moment of the release no CPU translates through the
    /// old root: this one just switched away, the machine's switches all flush,
    /// and the task is marked running here and nowhere else, so no other CPU
    /// ever held it.  A release done before the switch would have the pool
    /// handing the old root's frame to the new space while this CPU still
    /// walked it.
    ///
    /// ## Why the failure is answerless rather than partial
    ///
    /// Every step that can fail happens before the task is touched: the file
    /// is read whole, the image is loaded into a whole new space, and only
    /// then is the task's space, context and frame replaced.  A failure
    /// leaves the task exactly as it was, running the program it was running,
    /// and the caller answers an error rather than a pid.
    /// Read a program file and build the address space it runs in.
    ///
    /// This is the whole of what an image needs, the file read whole from
    /// the registry's filesystem, parsed into segments, mapped page by page
    /// at the addresses the loader accepted, a stack of the kernel's own
    /// choosing above the image, the window and break recorded, and the exec
    /// block written at the stack's top.  Both [`Self::exec_current`] and
    /// [`Self::spawn_from_file`] end here, because both need all of it and
    /// neither half of it is exec's alone; an exec replaces the calling
    /// task's image with what comes back, a spawn hands it to a task that
    /// does not exist yet.
    ///
    /// Answers the space, the entry, and the stack pointer the program
    /// starts at, or **why** the file is not a program this kernel will run.
    ///
    /// The error is not `Option` and that is the whole point of its shape.  A
    /// caller that answered `None` told a program "out of memory" for a file
    /// that did not exist and for an image the loader refused by name, which
    /// are three different facts a program acts on differently: a missing
    /// program is the caller's path mistake, a malformed one is the file's
    /// shape, and only the third is the pool.  Every failure below therefore
    /// names itself, and the loader's own words reach the log rather than
    /// being thrown away -- `LoadError::as_str` had no caller before this.
    ///
    /// Every failure inside releases the space it built, so a refused image
    /// costs the pool nothing, which is also why the parse runs before
    /// `AddressSpace::new` allocates the root: a caller that parsed afterwards
    /// answered an error on a malformed file and left a frame behind for every
    /// attempt, and any ring-3 program can attempt it as often as it likes.
    /// **A pure builder, and that is what fixes a lock order.**  It reads a
    /// file, parses it, allocates frames and maps them, and none of that
    /// touches the scheduler -- which is why the wrappers in
    /// `kernel/src/scheduler/mod.rs` call it **before** `with_scheduler` and
    /// hand the answer in.  It used to be called from inside the lock, and its
    /// first act is `crate::syscall::read_file`, which takes the registry's:
    /// the scheduler's lock held while the registry's was taken, against
    /// handlers that take them the other way.
    #[cfg(target_os = "none")]
    pub(crate) fn build_image_space(
        path: &str,
        arguments: &str,
        mode: abi::AbiMode,
        start: Option<&crate::process::linux_start::LinuxStart>,
    ) -> Result<crate::scheduler::BuiltImage, abi::Error> {
        // Resolve a relative image against the caller's directory before the
        // namespace sees it.  The contest programs exec siblings by bare name
        // (`execve("test_echo", ...)`) from `/contest/basic`, while the mount
        // namespace's `lookup` only accepts absolute paths; without this step
        // such an exec is reported NotFound even though the file is present.
        // Spawned contest images carry an absolute path and take the fast path.
        let resolved;
        let path = if path.starts_with('/') {
            path
        } else {
            let base = crate::scheduler::current_dir()
                .and_then(|bytes| alloc::string::String::from_utf8(bytes).ok())
                .unwrap_or_else(|| alloc::string::String::from("/"));
            resolved = fs::path::normalize_path(path, &base).map_err(|_| abi::Error::NotFound)?;
            resolved.as_str()
        };

        // The file, whole, from the filesystem the registry serves.  The read
        // is bounded by the loader's own ceiling, a program bigger than this
        // is one the caller refuses before it maps.  Its error is the caller's:
        // `NotFound` for a path nothing answers, `PermissionDenied` for an
        // identity the policy refuses, `OutOfMemory` for a file past the bound.
        let mut bytes = crate::syscall::read_file(
            path,
            security::mac::MAC_TYPE_SYSTEM,
            crate::loader::MAX_IMAGE_BYTES,
        )?;

        // The image, parsed **before** any frame is taken.  The order is the
        // leak: `AddressSpace::new` allocates the root table, so a caller that
        // parsed afterwards and answered an error on a malformed file left a
        // frame behind for every attempt, and any ring-3 program can attempt
        // it as often as it likes, which makes a local mistake into a way to
        // exhaust the pool.  `load` takes nothing but the bytes, so it goes
        // first and a refused image costs nothing.
        //
        // A refusal is `InvalidArgument`, which is what the loaders's own
        // vocabulary is: every `LoadError` says the file is not an image this
        // kernel maps, and none of them says the pool is short.  The line
        // quotes the loader's reason, because "the file is not an elf image"
        // and "a segment the loader will not map" are one call apart and a
        // program that has to guess which is a program debugging blind.
        // A Linux contest program is linked near `0x1000`, below this kernel's
        // user window, and a LoongArch build may be a PIE with relative
        // pointers.  Relocating it into the program's window before validation
        // makes its segments mappable, and applying its relative fixups to the
        // bytes here makes those pointers name the same program; a native
        // program keeps the loader's fixed-base answer unchanged.
        // A dynamically linked Linux program names its interpreter, which
        // is loaded beside it and started instead; the program's own
        // relocations are the interpreter's to apply.
        let interpreter = if mode == abi::AbiMode::Linux {
            crate::loader::interpreter_path(&bytes).map(alloc::string::String::from)
        } else {
            None
        };
        let image = match if mode == abi::AbiMode::Linux
            && crate::loader::is_fixed_executable(&bytes)
        {
            // An `ET_EXEC` program has no relocations and runs where it was
            // linked; see `address_space::LOW_USER`.  So does one with an
            // interpreter: musl's dynamic tests are `ET_EXEC`, and its loader
            // calls their code by the addresses they were linked at.
            crate::loader::load_fixed(&bytes, arch::ELF_MACHINE)
        } else if interpreter.is_some() {
            crate::loader::load_dynamic(&bytes, arch::ELF_MACHINE, crate::process::program_base(1))
        } else if mode == abi::AbiMode::Linux {
            crate::loader::load_relocated(
                &mut bytes,
                arch::ELF_MACHINE,
                crate::process::program_base(1),
            )
        } else {
            crate::loader::load(&bytes, arch::ELF_MACHINE)
        } {
            Ok(image) => image,
            Err(error) => {
                arch::serial::write_str("protofire: refused ");
                arch::serial::write_str(path);
                arch::serial::write_str(", ");
                arch::serial::write_str(error.as_str());
                arch::serial::write_str("\n");
                return Err(abi::Error::InvalidArgument);
            }
        };

        // SAFETY: a fresh root, owned by the space this builder is making and
        // by no other.
        let Some(mut space) = (unsafe { crate::address_space::AddressSpace::new() }) else {
            return Err(abi::Error::OutOfMemory);
        };
        // The loader's own line: the file was read and parsed into segments,
        // which is the one fact the exec'd and opened lines cannot carry
        // they say a program ran, this one says the *loader* ran.
        arch::serial::write_str("protofire: loaded ");
        arch::serial::write_str(path);
        arch::serial::write_str(", ");
        arch::serial::write_u32(image.segment_count as u32);
        arch::serial::write_str(" segment(s), entry ");
        arch::serial::write_hex(image.entry as u64);
        arch::serial::write_str("\n");
        // One slot per page the image can have, not per segment: the list
        // merges segments that share a page, so its size is the page count of
        // the largest image the loader admits.  It was `MAX_SEGMENTS * 2`
        // sixteen, which is a bound on segments and was doing double duty as
        // a bound on pages, and the two are not the same number.
        // `MAX_IMAGE_FRAMES`, not the space's ownership bound: this array is
        // one slot per page an **image** can have, and the ownership bound now
        // also covers what a program acquires at run time.  Sizing this by the
        // latter made it 32 KiB of kernel stack, which is a fault three frames
        // below `USER_BASE` rather than a refusal.
        //
        // A heap list now: the contest's static programs are megabytes, and a
        // slot per page on the kernel stack was the same fault again.
        if let Err(error) = Self::map_image(&mut space, &image, &bytes) {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it, which is
            // `release`'s contract.
            unsafe { space.release() };
            return Err(error);
        }
        let mut dynamic = None;
        if let Some(interpreter) = interpreter.as_deref() {
            match Self::load_interpreter(&mut space, interpreter, path) {
                Ok(found) => dynamic = Some(found),
                Err(error) => {
                    arch::serial::write_str("protofire: no interpreter ");
                    arch::serial::write_str(interpreter);
                    arch::serial::write_str(" for ");
                    arch::serial::write_str(path);
                    arch::serial::write_str("\n");
                    // SAFETY: as above; the space was never installed.
                    unsafe { space.release() };
                    return Err(error);
                }
            }
        }

        if mode == abi::AbiMode::Linux {
            let default_start;
            let start = match start {
                Some(start) => start,
                None => {
                    default_start =
                        crate::process::linux_start::LinuxStart::with_arguments(alloc::vec![
                            alloc::string::String::from(path)
                        ]);
                    &default_start
                }
            };
            return Self::finish_linux_image(space, &image, path, start, dynamic);
        }

        // The stack, one page past the image's own end: the loader's layout is
        // the program's, and the stack is the kernel's addition to it.
        //
        // Answered rather than propagated with `?`: the space exists by now and
        // has frames in it, so every way out of this function has to release it
        // or the frames stay taken.  A `?` here would be the same leak the
        // parse order above was moved to avoid.
        let Some(image_top) = image.image_top() else {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it, which is
            // `release`'s contract.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        };
        let stack_page = (image_top + paging::PAGE_SIZE) & !(paging::PAGE_SIZE - 1);
        // SAFETY: the frame comes from the pool.
        let Some(stack_frame) = crate::address_space::allocate_image_frame() else {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        };
        if !space.own(stack_frame) {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it, which is
            // `release`'s contract.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        }
        // SAFETY: the address is one page past the loader's checked segments,
        // which puts it in the same window; the frame is this space's own.
        let stack_ok = unsafe {
            space.map_page_with(
                stack_page,
                stack_frame,
                paging::Permissions {
                    writable: true,
                    executable: false,
                    user: true,
                    cache: paging::Cache::Normal,
                },
            )
        };
        if !stack_ok {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it, which is
            // `release`'s contract.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        }
        // Where this program may grow: its window, and the break it grows
        // from.  Recorded here because this is the only place that knows both
        //, the window is what `program_base` names, and the image's end is
        // what the loader computed a few lines up and was, until now, dropped.
        //
        // The break starts **one page past the stack**, so a program's `Brk`
        // cannot grow into its own stack.  The reservations a `Mmap` makes come
        // down from the window's top, so the two ends meet in the middle and
        // the gap between them is what a program can actually use.
        let window_base = crate::process::program_base(1);
        let window_end = window_base + crate::address_space::USER_WINDOW;
        let break_base = stack_page + paging::PAGE_SIZE;
        space.set_window(window_base, window_end);
        space.set_brk(break_base);

        // The exec block: the one inheritance an `exec` carries.  The words go
        // below the stack top, the pointer starts at them, and the path's
        // bytes sit where [`crate::process::EXEC_PATH_OFFSET`] says, written
        // through the frame's physical address, the same place the boot writes
        // a pipe end into a stack it has not started yet.  The path is the one
        // this exec was called with, which is what a program that wants to
        // re-exec itself reads.
        let stack_top = stack_page + paging::PAGE_SIZE;
        let block_top = stack_top - crate::process::EXEC_BLOCK_BYTES;
        // SAFETY: the frame is the new space's own stack, zeroed by the pool
        // and not yet run; the block is `EXEC_BLOCK_BYTES` at its top and the
        // path, arguments and environment are far shorter than the block.
        unsafe {
            let block =
                (stack_frame + paging::PAGE_SIZE - crate::process::EXEC_BLOCK_BYTES) as *mut u64;
            // The word at [sp] points at the path's bytes, not at itself: a
            // program reads [sp] and passes it straight to `Open`, so the
            // pointer is the one value that has to name the bytes.
            block.write((block_top + crate::process::EXEC_PATH_OFFSET) as u64);
            let path_at = (block.cast::<u8>()).add(crate::process::EXEC_PATH_OFFSET);
            for (index, byte) in path.as_bytes().iter().enumerate() {
                path_at.add(index).write(*byte);
            }
            path_at.add(path.len()).write(0);

            // The arguments, after the path's NUL.  What the kernel stores is
            // the caller's string **unchanged**: it does not split on spaces,
            // because splitting is quoting's job and quoting is a program's
            // decision, and a kernel that split would be deciding that a path
            // with a space in it cannot be named.  `ArgCount` answers one when
            // this string is not empty, which makes `ArgValue(0)` the whole of
            // what was passed.
            let arguments_at = path_at.add(path.len() + 1);
            for (index, byte) in arguments.as_bytes().iter().enumerate() {
                arguments_at.add(index).write(*byte);
            }
            arguments_at.add(arguments.len()).write(0);
            block.add(1).write(u64::from(!arguments.is_empty()));
            block.add(2).write(if arguments.is_empty() {
                0
            } else {
                (block_top + crate::process::EXEC_PATH_OFFSET + path.len() + 1) as u64
            });

            // The environment, after the arguments: one record the kernel
            // writes into every block, because there is nothing to inherit and
            // no call to set one.  The pointer at [sp + 24] is what a program
            // reads directly, and `EnvValue` copies the same bytes for a
            // program that would rather ask.
            let environment_at = arguments_at.add(arguments.len() + 1);
            for (index, byte) in crate::process::DEFAULT_ENVIRONMENT.iter().enumerate() {
                environment_at.add(index).write(*byte);
            }
            environment_at
                .add(crate::process::DEFAULT_ENVIRONMENT.len())
                .write(0);
            block.add(3).write(environment_at as u64);
        }

        Ok((space, image.entry, block_top))
    }

    /// Map a loaded image's segments into `space`, copying their bytes.
    ///
    /// The caller releases the space on an error: everything mapped so far
    /// is the space's own, so the release takes it all back.
    #[cfg(target_os = "none")]
    fn map_image(
        space: &mut crate::address_space::AddressSpace,
        image: &crate::loader::Image,
        bytes: &[u8],
    ) -> Result<(), abi::Error> {
        let mut mapped: alloc::vec::Vec<(usize, usize, paging::Permissions)> =
            alloc::vec::Vec::new();
        for segment in image.segments() {
            for plan in crate::loader::pages(segment) {
                let permissions = paging::Permissions {
                    writable: segment.writable,
                    executable: segment.executable,
                    user: true,
                    cache: paging::Cache::Normal,
                };
                let existing = mapped
                    .iter_mut()
                    .find(|(va, _, _)| *va == plan.virtual_address);
                if let Some((_, frame, perms)) = existing {
                    // The page is shared: this segment's bytes join the frame
                    // it already has, and its permissions have to be computed
                    // from **both** segments rather than from one union.
                    //
                    // What was here was `|=` on each bit, which is exactly the
                    // pair `loader::checked` refuses arrived at from two
                    // segments that are each legal: a read-write data segment
                    // ending in a page a read-execute text segment starts in
                    // produced read-write-**execute**.  W^X is a rule about the
                    // page a program gets, not about the segment a file
                    // describes, and a page that two segments share has to
                    // satisfy both restrictions.
                    //
                    // The honest answer is a refusal.  The loader's own rule
                    // is that a segment both writable and executable is not
                    // loaded, and the page a shared frame produces is the same
                    // state; a page that must be writable for one segment and
                    // executable for another cannot be given to a program
                    // without breaking that rule.  Intersecting the writable
                    // bits would make the page read-only for the data segment
                    // that needs to write it, which is a different bug with a
                    // fault as its symptom; refusing names the image's shape
                    // as the problem, which is what it is.
                    perms.writable |= permissions.writable;
                    perms.executable |= permissions.executable;
                    if perms.writable && perms.executable {
                        // The page two legal segments share would be writable
                        // and executable, and that is the image's shape rather
                        // than the pool's state, so it is refused as one.
                        return Err(abi::Error::InvalidArgument);
                    }
                    if plan.copy_len > 0 {
                        // SAFETY: both ranges are in bounds, the loader
                        // checked the file range, and the frame is a whole
                        // page whose offset the plan names.
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                bytes[plan.file_offset..].as_ptr(),
                                (*frame as *mut u8).add(plan.frame_offset),
                                plan.copy_len,
                            );
                        }
                    }
                    // SAFETY: the address passed the loader's window check,
                    // and the frame is this space's own.
                    let mapped_again =
                        unsafe { space.map_page_with(plan.virtual_address, *frame, *perms) };
                    if !mapped_again {
                        return Err(abi::Error::OutOfMemory);
                    }
                    continue;
                }
                // SAFETY: the frame comes from the pool.
                let Some(frame) = crate::address_space::allocate_image_frame() else {
                    return Err(abi::Error::OutOfMemory);
                };
                if !space.own(frame) {
                    return Err(abi::Error::OutOfMemory);
                }
                if plan.copy_len > 0 {
                    // SAFETY: both ranges are in bounds, the loader checked
                    // the file range, and the frame is a whole page whose
                    // offset the plan names.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            bytes[plan.file_offset..].as_ptr(),
                            (frame as *mut u8).add(plan.frame_offset),
                            plan.copy_len,
                        );
                    }
                }
                // SAFETY: the address passed the loader's window check, and
                // the frame is this space's own.
                let mapped_now =
                    unsafe { space.map_page_with(plan.virtual_address, frame, permissions) };
                if !mapped_now {
                    return Err(abi::Error::OutOfMemory);
                }
                mapped.push((plan.virtual_address, frame, permissions));
            }
        }
        Ok(())
    }

    /// Load the interpreter a dynamic program names, answering its entry and
    /// the base it was moved to.
    ///
    /// The name is the program's toolchain's: `/lib/ld-linux-*.so.1` for
    /// glibc and `/lib/ld-musl-*.so.1` for musl.  The contest disk keeps each
    /// libc's files under its own directory instead, `/glibc/lib` beside
    /// `/glibc`'s programs and `/musl/lib` beside `/musl`'s, where musl's
    /// interpreter is its `libc.so`.  So the path as named is tried first,
    /// then the same file name in the `lib` beside the program's top
    /// directory, then, for musl, that directory's `libc.so`.
    ///
    /// The interpreter goes [`INTERPRETER_SPAN`] below the window's top: the
    /// break grows up from the program and the mapping cursor down from the
    /// top, and both step over pages already mapped.
    #[cfg(target_os = "none")]
    fn load_interpreter(
        space: &mut crate::address_space::AddressSpace,
        interpreter: &str,
        program: &str,
    ) -> Result<(usize, usize), abi::Error> {
        let name = interpreter.rsplit('/').next().unwrap_or(interpreter);
        let mut candidates = alloc::vec![alloc::string::String::from(interpreter)];
        let mut parts = program.trim_start_matches('/').split('/');
        if let (Some(root), Some(_)) = (parts.next(), parts.next()) {
            candidates.push(alloc::format!("/{root}/lib/{name}"));
            if name.starts_with("ld-musl") {
                candidates.push(alloc::format!("/{root}/lib/libc.so"));
            }
        }
        // The contest disk's `basic` programs are byte-identical under both
        // libc directories and all link against glibc's loader, so a program
        // under `musl/` still needs `/glibc/lib/ld-linux-*`.  Search both
        // lib directories by name: the loader a program asks for is stored
        // under one of them, whichever directory the program itself sits in.
        for root in ["glibc", "musl"] {
            let candidate = alloc::format!("/{root}/lib/{name}");
            if !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
        let window_end = crate::process::program_base(1) + crate::address_space::USER_WINDOW;
        let base = window_end - INTERPRETER_SPAN;
        let mut last = abi::Error::NotFound;
        for candidate in &candidates {
            let bytes = match crate::syscall::read_file(
                candidate,
                security::mac::MAC_TYPE_SYSTEM,
                crate::loader::MAX_IMAGE_BYTES,
            ) {
                Ok(bytes) => bytes,
                Err(error) => {
                    last = error;
                    continue;
                }
            };
            let image =
                crate::loader::load_dynamic(&bytes, arch::ELF_MACHINE, base).map_err(|error| {
                    arch::serial::write_str("protofire: refused interpreter ");
                    arch::serial::write_str(candidate);
                    arch::serial::write_str(", ");
                    arch::serial::write_str(error.as_str());
                    arch::serial::write_str("\n");
                    abi::Error::InvalidArgument
                })?;
            if image.image_top().is_none_or(|top| top > window_end) {
                return Err(abi::Error::InvalidArgument);
            }
            Self::map_image(space, &image, &bytes)?;
            arch::serial::write_str("protofire: loaded interpreter ");
            arch::serial::write_str(candidate);
            arch::serial::write_str(", entry ");
            arch::serial::write_hex(image.entry as u64);
            arch::serial::write_str("\n");
            return Ok((image.entry, base));
        }
        Err(last)
    }

    /// Give a loaded Linux image its stack and its start block.
    ///
    /// The stack is [`LINUX_STACK_PAGES`] pages, mapped now rather than on
    /// fault, with a guard page below it: busybox's shell and the libc tests
    /// recurse further than the single page the basic programs fitted in.  An
    /// image in the user window keeps its stack just above its end, as before.
    /// An image linked low (`address_space::LOW_USER`) puts its stack at the
    /// bottom of the window instead, because its own end is below the window
    /// and the break and the mapping cursor are positions inside it.
    ///
    /// The top of the stack is the block [`stack_block`] lays out: `argc`,
    /// `argv`, `envp` and the auxiliary vector, which is what a Linux `_start`
    /// reads.  The answer's last word is that block's address, the stack
    /// pointer the program starts with.
    ///
    /// [`stack_block`]: crate::process::linux_start::stack_block
    #[cfg(target_os = "none")]
    fn finish_linux_image(
        mut space: crate::address_space::AddressSpace,
        image: &crate::loader::Image,
        path: &str,
        start: &crate::process::linux_start::LinuxStart,
        dynamic: Option<(usize, usize)>,
    ) -> Result<crate::scheduler::BuiltImage, abi::Error> {
        use crate::process::linux_start;
        let page = paging::PAGE_SIZE;
        let window_base = crate::process::program_base(1);
        let window_end = window_base + crate::address_space::USER_WINDOW;
        let Some(image_top) = image.image_top() else {
            // SAFETY: built by the caller's chain and never installed.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        };
        let stack_base = if image_top <= crate::address_space::USER_BASE {
            window_base + page
        } else {
            image_top.next_multiple_of(page) + page
        };
        let stack_top = stack_base + LINUX_STACK_PAGES * page;
        if stack_top + page > window_end {
            // SAFETY: as above.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        }
        let mut frames = alloc::vec::Vec::with_capacity(LINUX_STACK_PAGES);
        for index in 0..LINUX_STACK_PAGES {
            let Some(frame) = crate::address_space::allocate_image_frame() else {
                // SAFETY: as above.
                unsafe { space.release() };
                return Err(abi::Error::OutOfMemory);
            };
            // SAFETY: a fresh frame mapped once, at a page of this space's
            // window nothing else has taken.
            let mapped = space.own(frame)
                && unsafe {
                    space.map_page_with(
                        stack_base + index * page,
                        frame,
                        paging::Permissions {
                            writable: true,
                            executable: false,
                            user: true,
                            cache: paging::Cache::Normal,
                        },
                    )
                };
            if !mapped {
                // SAFETY: as above.
                unsafe { space.release() };
                return Err(abi::Error::OutOfMemory);
            }
            frames.push(frame);
        }
        // The page a signal handler returns into: `rt_sigreturn`, read and
        // execute only, at the top of the window.
        let trampoline = crate::process::linux_signals::trampoline_address();
        let Some(code_frame) = crate::address_space::allocate_image_frame() else {
            // SAFETY: as above.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        };
        for (index, word) in crate::process::linux_signals::trampoline_code()
            .iter()
            .enumerate()
        {
            // SAFETY: a fresh, zeroed frame of the pool, written before it is
            // mapped anywhere; the offsets are inside its first bytes.
            unsafe { (code_frame as *mut u32).add(index).write(*word) };
        }
        // SAFETY: the frame is this space's own from here, and the page is
        // the window's last, which nothing has mapped.
        let mapped = space.own(code_frame)
            && unsafe {
                space.map_page_with(
                    trampoline,
                    code_frame,
                    paging::Permissions {
                        writable: false,
                        executable: true,
                        user: true,
                        cache: paging::Cache::Normal,
                    },
                )
            };
        if !mapped {
            // SAFETY: as above.
            unsafe { space.release() };
            return Err(abi::Error::OutOfMemory);
        }
        space.set_window(window_base, window_end);
        space.set_brk(stack_top + page);

        let mut auxiliary = linux_start::auxiliary(
            image.entry,
            image.program_headers,
            image.program_header_count,
            page,
            100,
        );
        // A dynamic program starts in its interpreter, which finds itself
        // through `AT_BASE` and the program through `AT_PHDR` and `AT_ENTRY`.
        if let Some((_, base)) = dynamic
            && let Some(slot) = auxiliary
                .iter_mut()
                .find(|(key, _)| *key == linux_start::AT_BASE)
        {
            slot.1 = base;
        }
        let mut random = [0u8; 16];
        if crate::random::fill(&mut random).is_err() {
            // An unseeded boot still gives sixteen bytes; they are a stack
            // guard's seed, not a key, and the address differs per program.
            random = ((stack_top as u128) << 64 | image.entry as u128).to_le_bytes();
        }
        let (sp, block) = linux_start::stack_block(stack_top, start, path, &auxiliary, random);
        if block.len() > LINUX_STACK_PAGES * page / 2 {
            // Arguments that fill half the stack leave the program nothing to
            // run on; `E2BIG` is Linux's answer and `InvalidArgument` ours.
            // SAFETY: as above.
            unsafe { space.release() };
            return Err(abi::Error::InvalidArgument);
        }
        for (offset, byte) in block.iter().enumerate() {
            let address = sp + offset;
            let frame = frames[(address - stack_base) / page];
            // SAFETY: the frame is this space's own stack page, zeroed by the
            // pool and not yet run, and the offset is inside it.
            unsafe { (frame as *mut u8).add(address % page).write(*byte) };
        }
        Ok((space, dynamic.map_or(image.entry, |(entry, _)| entry), sp))
    }

    /// Start a new task running the program at `path`, and answer its pid.
    ///
    /// This is `spawn`: a **new** task, a **new** pid, the caller as its
    /// parent, running a program the caller named.  The image is the shared
    /// [`Self::build_image_space`] construction, the same read, the same
    /// loader, the same stack and exec block an `exec` builds, and what
    /// differs is where it lands: not the calling task's own image, but a
    /// task that did not exist before this call.  The child inherits
    /// nothing: no descriptors, no address space, no position, a fresh
    /// process opens its own files, which is the reading least privilege
    /// needs of a program the caller chose but did not vouch for byte for
    /// byte.
    ///
    /// The child is [`State::Runnable`] when this answers, so the next CPU
    /// that asks for work claims it; nothing here runs it directly, because
    /// the caller keeps the CPU it is on and the answer it is waiting for.
    ///
    /// The error is [`Self::build_image_space`]'s, unchanged: a path nothing
    /// answers, a file the policy refuses, an image the loader will not map,
    /// and a pool that cannot hold the space are four facts and the caller
    /// gets the one that happened.
    #[cfg(target_os = "none")]
    pub fn spawn_from_file(
        &mut self,
        path: &str,
        arguments: &str,
        parent_pid: u32,
        built: crate::scheduler::BuiltImage,
        mode: abi::AbiMode,
    ) -> Result<u32, abi::Error> {
        let (space, entry, block_top) = built;
        let pid = self.next_pid;
        self.next_pid += 1;

        let mut child = Task::new("child", entry, block_top, space);
        child.identify(pid, parent_pid);
        child.lineage = self.lineage_for_child(parent_pid, pid);
        child.set_image_path(path);
        child.set_arguments(arguments);
        // The task carries the ABI its image's stack was built for: the two
        // are set in one call so there is no window where a Linux image runs
        // under the native dispatcher.
        child.set_abi_mode(mode);
        if mode == abi::AbiMode::Linux {
            child.set_directory_from_image(path);
        }
        self.admit_task(child);
        Ok(pid)
    }

    /// Start a second thread in the calling task's process.
    ///
    /// The design RFC 0018 chose, in its smallest form: **the space does not
    /// move.**  It stays in the task that already holds it and the new task
    /// runs in the same one, which is why nothing here touches `exec` or the
    /// page tables.  The two tasks are the same process -- same pid, same
    /// signal ring, same space -- and differ in the three things a thread
    /// really is: a context, a state, and a stack.
    ///
    /// `entry` and `stack_top` are the caller's, because a kernel that picked
    /// a stack would be deciding a program's memory layout.  `argument` goes
    /// into the thread's **first argument register**, and that is not a
    /// detail: `starting_context` builds a program-entry frame and leaves the
    /// argument registers zero, so the first version of this had every thread
    /// write address zero and fault on its first instruction.  Measured as
    /// `fault at 0x0, write`.
    ///
    /// The caller's pid is the process's, and it is what the thread id's
    /// difference is measured against: `GetPid` in the thread answers the
    /// process, `ListThreads` names the thread, and a parent waits on the
    /// process.
    #[cfg(target_os = "none")]
    pub fn spawn_thread(
        &mut self,
        cpu: usize,
        entry: usize,
        argument: usize,
        stack_top: usize,
    ) -> Option<u32> {
        let (mut thread, tid) = self.thread_of_current(cpu, entry, stack_top)?;
        // The argument, in the register the machine's call convention puts the
        // first one in.  `arch::set_argument` is the same call the signal
        // delivery path makes, so a thread entry reads its argument exactly
        // where a signal handler reads the signal number.
        arch::set_argument(thread.context_mut(), 0, argument);
        self.admit_task(thread);
        Some(tid)
    }

    /// Start a Linux thread: `clone` with `CLONE_VM | CLONE_THREAD`.
    ///
    /// Linux's thread is the fork's shape without the copy: the new task
    /// resumes after the call with its parent's registers, answering zero,
    /// on the stack the caller passed and, with `CLONE_SETTLS`, with the
    /// thread pointer the caller passed.  The space is the process's, reached
    /// through the pid as a native thread's is.
    #[cfg(target_os = "none")]
    pub fn spawn_linux_thread(
        &mut self,
        cpu: usize,
        frame: &Context,
        stack: usize,
        tls: Option<usize>,
        clear_tid: usize,
    ) -> Option<u32> {
        let (mut thread, tid) = self.thread_of_current(cpu, 0, 0)?;
        thread.clear_tid = clear_tid;
        *thread.context_mut() = *frame;
        arch::set_stack_pointer(thread.context_mut(), stack);
        arch::set_return_value(thread.context_mut(), 0);
        if let Some(tls) = tls {
            arch::set_thread_pointer(thread.context_mut(), tls);
        }
        self.admit_task(thread);
        Some(tid)
    }

    /// A new thread task of the running task's process, not yet admitted,
    /// and its id: everything a thread inherits from the task that made it.
    #[cfg(target_os = "none")]
    fn thread_of_current(
        &mut self,
        cpu: usize,
        entry: usize,
        stack_top: usize,
    ) -> Option<(Task, u32)> {
        let caller = self.running.get(cpu).copied().flatten()?;
        let (pid, parent) = {
            let task = self.tasks.get(caller)?;
            (task.pid, task.parent)
        };
        // A thread of a process that already has one: the pid names the
        // process, and the tid is a fresh number from the same counter, so a
        // tid can never equal a live pid that means something else.
        let tid = self.next_pid;
        self.next_pid += 1;

        // The spawner's own task, used for everything a thread inherits.  Read
        // before the new one is built so a lookup that failed cannot leave a
        // half-copied thread behind.
        let template = self.tasks.get(caller)?;
        let abi_mode = template.abi_mode;
        let signals = template.linux_signals.inherited();
        let identity = (template.user_id, template.group_id);
        let affinity = template.cpu_affinity;
        let realtime = template.realtime;
        let path = (template.image_path, template.image_path_len);
        let arguments = (template.arguments, template.arguments_len);
        let directory = (template.current_dir, template.current_dir_len);
        let name = (template.process_name, template.process_name_len);

        // A task whose **space is `None`** and whose process holds one: the
        // space stays where it is, and this task reaches it through the pid.
        let mut thread = Task::new_without_space("thread", entry, stack_top);
        thread.name_thread(tid, pid, parent);
        thread.abi_mode = abi_mode;
        thread.linux_signals = signals;
        thread.inherit_identity(identity);
        thread.inherit_affinity(affinity);
        thread.realtime = realtime;
        thread.image_path = path.0;
        thread.image_path_len = path.1;
        thread.arguments = arguments.0;
        thread.arguments_len = arguments.1;
        thread.current_dir = directory.0;
        thread.current_dir_len = directory.1;
        thread.process_name = name.0;
        thread.process_name_len = name.1;
        Some((thread, tid))
    }

    /// Whether the running task may replace its process's image.
    ///
    /// Only a task that is the whole process may.  A sibling would go on
    /// running at addresses that name the new image, on a stack the old one
    /// held, through a root this call frees.  POSIX ends every other thread;
    /// this kernel does not do that yet, and a refusal the program can see is
    /// the honest answer until it does.
    #[cfg(target_os = "none")]
    pub(crate) fn may_exec(&self, cpu: usize) -> bool {
        let Some(index) = self.running.get(cpu).copied().flatten() else {
            return false;
        };
        let Some(task) = self.tasks.get(index) else {
            return false;
        };
        task.space.is_some() && self.surviving_thread(index, task.pid).is_none()
    }

    #[cfg(target_os = "none")]
    pub fn exec_current(
        &mut self,
        cpu: usize,
        frame: &mut Context,
        path: &str,
        arguments: &str,
        built: crate::scheduler::BuiltImage,
    ) -> Result<u32, abi::Error> {
        let (space, entry, block_top) = built;
        let Some(task_index) = self.running.get(cpu).copied().flatten() else {
            // SAFETY: the image was built for this call and no instruction
            // since could have installed it, which is `release`'s contract.
            unsafe { space.release() };
            return Err(abi::Error::InvalidArgument);
        };

        let new_root = space.root();
        // Every exit from here releases the space it built.  The task index
        // came from `running[cpu]` and the space was built around it, so the
        // lookups cannot fail today, but "cannot fail" and "leaks a whole
        // address space if it does" are not a pair worth keeping, and the
        // checked form costs one branch on a path that already parsed a file.
        let Some(pid) = self.tasks.get(task_index).map(|task| task.pid()) else {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it, which is
            // `release`'s contract.
            unsafe { space.release() };
            return Err(abi::Error::InternalError);
        };
        let Some(task) = self.tasks.get_mut(task_index) else {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it, which is
            // `release`'s contract.
            unsafe { space.release() };
            return Err(abi::Error::InternalError);
        };
        // `may_exec` refused a spawned thread and a thread with siblings before
        // anything was built, and only this task can have changed that since.
        // The arm stays because the replacement below would otherwise leave the
        // process's pages owned by two tasks, and whichever exited first would
        // free what the other was still running.
        //
        // `InvalidArgument` and not `OutOfMemory`: nothing about the pool is
        // wrong here, and a program that retried on `OutOfMemory` would retry
        // for ever.
        if task.space.is_none() {
            // SAFETY: this space was built by the call chain above and no
            // instruction since could have installed it, which is
            // `release`'s contract.
            unsafe { space.release() };
            return Err(abi::Error::InvalidArgument);
        }
        // The space the task ran in before this call, if it had one of its own.
        // `None` means it ran on the kernel's table, which no ring-3 task does;
        // the arm exists so the possibility is stated, and it carries on rather
        // than returning, because the new space is already installed in the
        // task and it is the one the epilogue will run on.
        let old_space = task.space.replace(space);
        // Everything else that belonged to the image being replaced.  A space
        // and a context are only half of what a process is: the fault handler,
        // the signal mask, the queued signals, the per-signal handlers and a
        // delivery mid-flight all belonged to the program that is going away,
        // and they used to survive into the new image.  A program that exec'd
        // then inherited the previous program's fault handler and its
        // undelivered signals, which is a channel between two images that never
        // agreed to share anything.
        task.clear_image_state();
        // The new image's path, which is the one the program will read back:
        // `exec` replaced what the task runs, so the path it was started from
        // is this call's argument and not the previous image's.
        task.set_image_path(path);
        task.set_arguments(arguments);
        // A fresh context, not a copy: the program starts at its own first
        // instruction, on a stack that carries the exec block and nothing from
        // the program it replaced.
        *task.context_mut() = crate::scheduler::starting_context(entry, block_top);
        // And the trap frame resumes the new image, because the caller's
        // epilogue is what returns to a program and this task is the one
        // running.
        *frame = *task.context();

        // The close-on-exec descriptors were closed by the **caller**, before
        // this lock: the flag belongs to the image being replaced, and the
        // registry's lock must not be taken while this one is held.  See
        // `exec_current`'s note on the lock order.

        // SAFETY: the new root is a live table this task owns, and every root
        // shares the kernel's entry 0, which covers the code performing the
        // call.
        unsafe { arch::switch_address_space(new_root) };
        // Shared mappings belonged to the image being replaced.  Move their
        // logical attach counts now, then release the old space: this CPU has
        // installed the new root, and no other CPU can hold a task that is not
        // in its running slot.
        if let Some(mut old_space) = old_space {
            for identifier in old_space.detach_logical_attachments() {
                crate::shm::target::release_space_attach(identifier);
            }
            // SAFETY: this CPU switched to the new root above.  A task can be
            // held by one CPU only; every other CPU that ran it switched away
            // before releasing its slot, and an idle CPU installs the kernel
            // root.  The switch above also flushed this CPU's old translations.
            unsafe { old_space.release() };
        }
        Ok(pid)
    }

    /// Sweep any finished task space the exit path could not release.
    ///
    /// The normal path releases a finished space in the switch that leaves it:
    /// the CPU installs the next root, or the kernel root when there is no next
    /// task, before the release.  This sweep remains for a finished task whose
    /// space was not taken by that path, and is safe at boot's end because
    /// every CPU has parked.
    ///
    /// A task whose space is already gone is skipped, so a second call answers
    /// zero instead of freeing a frame twice.
    ///
    /// Answers the cumulative number of process spaces released, not only the
    /// number this final sweep found.  Per-exit reclamation is the normal path
    /// now, so a count local to this call would read zero after doing all the
    /// work correctly.
    #[cfg(target_os = "none")]
    pub fn reap_finished(&mut self) -> usize {
        for task in &mut self.tasks {
            if task.state != State::Finished {
                continue;
            }
            let Some(space) = task.space.take() else {
                continue;
            };
            // SAFETY: the caller promises the machine is finished, so no CPU is
            // running a program and none will: every task is `Finished` and
            // every other CPU has been told to stop.
            unsafe { space.release() };
            self.spaces_reaped += 1;
        }
        self.spaces_reaped
    }
}

impl Scheduler {
    /// The lineage a new process `pid` of `parent_pid` joins: its own when
    /// its parent is the lineage source, otherwise its parent's.
    #[cfg_attr(not(target_os = "none"), allow(dead_code))]
    fn lineage_for_child(&self, parent_pid: u32, pid: u32) -> u32 {
        let source = crate::scheduler::lineage_source();
        if source != 0 && parent_pid == source {
            return pid;
        }
        self.tasks
            .iter()
            .find(|task| task.pid() == parent_pid)
            .map_or(0, |task| task.lineage)
    }
}
