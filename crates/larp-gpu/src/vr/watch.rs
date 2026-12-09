//! Hardware watchpoints (gta6 workspace, session 29; ported from VIctory's `vrscan.rs` `VICTORY_WATCH_WRITE`):
//! up to four addresses in debug registers 0-3 of every thread of the process; each distinct instruction that
//! touches one is logged once with its image offset, general registers and a few return-address candidates
//! from the stack. A diagnostic for finding the title's code that reads or writes a known piece of memory
//! (session 29: the skeleton's per-frame users). Threads started after arming are not watched.

use std::sync::atomic::{AtomicBool, Ordering};

static ARMED: AtomicBool = AtomicBool::new(false);
static WATCHED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

/// One watched address: `rw` 1 = write, 3 = read or write; `len` 1, 2, 4 or 8 bytes (aligned).
#[derive(Clone, Copy, Debug)]
pub struct Watch {
    pub at: usize,
    pub rw: u8,
    pub len: u8,
}

/// Arms the watchpoints in every other thread (once per process; later calls do nothing).
pub fn arm(list: &[Watch]) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, CONTEXT, GetThreadContext, SetThreadContext,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_SET_CONTEXT, THREAD_SUSPEND_RESUME,
    };
    const CONTEXT_DEBUG_REGISTERS_AMD64: u32 = 0x0010_0010;
    if list.is_empty() || ARMED.swap(true, Ordering::Relaxed) {
        return;
    }
    *WATCHED.lock().unwrap_or_else(|e| e.into_inner()) = list.iter().map(|w| w.at).collect();
    // SAFETY: registers our handler; it only reads the record and context.
    unsafe { AddVectoredExceptionHandler(1, Some(on_exception)) };
    let mut dr7 = 0u64;
    for (k, w) in list.iter().take(4).enumerate() {
        let len_bits: u64 = match w.len {
            1 => 0b00,
            2 => 0b01,
            8 => 0b10,
            _ => 0b11,
        };
        dr7 |= (1 << (2 * k)) | (u64::from(w.rw & 3) << (16 + 4 * k)) | (len_bits << (18 + 4 * k));
    }
    let mut armed = 0;
    // SAFETY: Toolhelp enumeration; each thread of our process suspended while its context changes.
    unsafe {
        let (pid, me) = (GetCurrentProcessId(), GetCurrentThreadId());
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
        let mut te: THREADENTRY32 = std::mem::zeroed();
        te.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut ok = Thread32First(snap, &mut te) != 0;
        while ok {
            if te.th32OwnerProcessID == pid && te.th32ThreadID != me {
                let h = OpenThread(THREAD_GET_CONTEXT | THREAD_SET_CONTEXT | THREAD_SUSPEND_RESUME, 0, te.th32ThreadID);
                if !h.is_null() {
                    SuspendThread(h);
                    let mut ctx: CONTEXT = std::mem::zeroed();
                    ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS_AMD64;
                    if GetThreadContext(h, &mut ctx) != 0 {
                        let a = |k: usize| list.get(k).map_or(0, |w| w.at as u64);
                        ctx.Dr0 = a(0);
                        ctx.Dr1 = a(1);
                        ctx.Dr2 = a(2);
                        ctx.Dr3 = a(3);
                        ctx.Dr7 = dr7;
                        ctx.ContextFlags = CONTEXT_DEBUG_REGISTERS_AMD64;
                        if SetThreadContext(h, &ctx) != 0 {
                            armed += 1;
                        }
                    }
                    ResumeThread(h);
                    CloseHandle(h);
                }
            }
            ok = Thread32Next(snap, &mut te) != 0;
        }
        CloseHandle(snap);
    }
    let shown: Vec<String> = list.iter().map(|w| format!("{:#x}/rw{}/{}", w.at, w.rw, w.len)).collect();
    tracing::info!(list = ?shown, threads = armed, "VR watch: watchpoints set");
}

unsafe extern "system" fn on_exception(info: *mut windows_sys::Win32::System::Diagnostics::Debug::EXCEPTION_POINTERS) -> i32 {
    const SINGLE_STEP: i32 = 0x8000_0004u32 as i32;
    // SAFETY: the system's record and context for this exception.
    unsafe {
        let rec = &*(*info).ExceptionRecord;
        if rec.ExceptionCode != SINGLE_STEP || !ARMED.load(Ordering::Relaxed) {
            return 0; // EXCEPTION_CONTINUE_SEARCH
        }
        let ctx = &mut *(*info).ContextRecord;
        let which = ctx.Dr6 & 0xf;
        static SEEN: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        let Ok(mut seen) = SEEN.try_lock() else { return -1 };
        if seen.len() < 512 && !seen.contains(&ctx.Rip) {
            seen.push(ctx.Rip);
            drop(seen);
            let base = super::patch::title_image().unwrap_or(0);
            let off = |v: u64| -> String {
                let v = v as usize;
                if v > base && v < base + 0x0800_0000 { format!("+{:#x}", v - base) } else { format!("{v:#x}") }
            };
            let stack: Vec<String> = (0..160)
                .map(|i| *((ctx.Rsp as usize + i * 8) as *const usize))
                .filter(|&w| w > base + 0x1000 && w < base + 0x0600_0000)
                .take(14)
                .map(|w| format!("+{:#x}", w - base))
                .collect();
            tracing::info!(
                rip = %off(ctx.Rip),
                dr6 = which,
                rax = %off(ctx.Rax), rbx = %off(ctx.Rbx), rcx = %off(ctx.Rcx), rdx = %off(ctx.Rdx),
                rsi = %off(ctx.Rsi), rdi = %off(ctx.Rdi), rbp = %off(ctx.Rbp), r8 = %off(ctx.R8), r9 = %off(ctx.R9),
                r10 = %off(ctx.R10), r11 = %off(ctx.R11), r12 = %off(ctx.R12), r13 = %off(ctx.R13), r14 = %off(ctx.R14),
                r15 = %off(ctx.R15), rsp = format_args!("{:#x}", ctx.Rsp),
                ?stack,
                "VR watch: touched by (rip is just past the instruction)"
            );
        }
        -1 // EXCEPTION_CONTINUE_EXECUTION
    }
}
