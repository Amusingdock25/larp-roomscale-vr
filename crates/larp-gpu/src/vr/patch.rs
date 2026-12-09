//! Patching the title's code at fixed image offsets of the one build we know (1.0.2.1), each
//! checked byte for byte before anything is written: the title image's base, an inline hook with a
//! trampoline, and running a write with every other thread suspended. Ported from VIctory's `titlepatch.rs`
//! (gta6 workspace, session 26) for the VR hooks (`vr::cam`).

/// The title image's base address, set by `apps/larp` once the image is mapped ([`super::install`]).
pub(crate) static BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub(crate) fn title_image() -> Option<usize> {
    Some(BASE.load(std::sync::atomic::Ordering::Relaxed)).filter(|&b| b != 0)
}

/// Replaces the first `entry.len()` (12..=32, whole instructions, position independent) bytes of the
/// function at image offset `offset` by a jump to `target` (`mov rax, imm64; jmp rax`: rax is clobbered
/// at the entry, which no x64 calling convention passes anything in); `slot` gets a trampoline that runs
/// those bytes and jumps back. Refused when the bytes there are not `entry`.
pub(crate) fn hook(
    offset: usize,
    entry: &[u8],
    target: usize,
    slot: &std::sync::atomic::AtomicUsize,
) -> Result<usize, &'static str> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect,
    };
    let n = entry.len();
    if n < 12 || n > 32 {
        return Err("entry length");
    }
    let base = title_image().ok_or("no title image")?;
    let at = base + offset;
    // SAFETY: the title's code, mapped; compared before anything is written.
    unsafe {
        if std::slice::from_raw_parts(at as *const u8, n) != entry {
            return Err("the function's first bytes differ (another build of the title?)");
        }
        let tramp = VirtualAlloc(
            std::ptr::null(),
            64,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        ) as *mut u8;
        if tramp.is_null() {
            return Err("no memory for the trampoline");
        }
        std::ptr::copy_nonoverlapping(entry.as_ptr(), tramp, n);
        let jump = |to: usize, out: *mut u8| {
            // mov rax, imm64; jmp rax
            *out = 0x48;
            *out.add(1) = 0xb8;
            (out.add(2) as *mut usize).write_unaligned(to);
            *out.add(10) = 0xff;
            *out.add(11) = 0xe0;
        };
        jump(at + n, tramp.add(n));
        slot.store(tramp as usize, std::sync::atomic::Ordering::Relaxed);
        let mut old = 0;
        if VirtualProtect(at as _, n, PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            return Err("VirtualProtect refused");
        }
        let mut patch = [0x90u8; 32];
        jump(target, patch.as_mut_ptr());
        with_others_suspended(|| std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, n));
        VirtualProtect(at as _, n, old, &mut old);
    }
    Ok(at)
}


/// Runs `f` with every other thread of the process suspended. Nothing is
/// allocated while they are (one may hold the heap's lock).
pub(crate) fn with_others_suspended(f: impl FnOnce()) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
        THREAD_SUSPEND_RESUME,
    };
    let mut ids = Vec::with_capacity(4096);
    // SAFETY: plain Toolhelp enumeration, then suspension of our own threads.
    unsafe {
        let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        let mut te: THREADENTRY32 = std::mem::zeroed();
        te.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut te) != 0;
        while ok {
            if te.th32OwnerProcessID == pid && te.th32ThreadID != me {
                ids.push(te.th32ThreadID);
            }
            ok = Thread32Next(snap, &mut te) != 0;
        }
        CloseHandle(snap);
        let mut held = Vec::with_capacity(ids.len());
        for &id in &ids {
            let h = OpenThread(THREAD_SUSPEND_RESUME, 0, id);
            if !h.is_null() {
                held.push(h);
            }
        }
        for &h in &held {
            SuspendThread(h);
        }
        f();
        for &h in &held {
            ResumeThread(h);
        }
        for h in held {
            CloseHandle(h);
        }
    }
}

