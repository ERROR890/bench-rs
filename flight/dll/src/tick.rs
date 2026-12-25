//! Running our code on the game's script thread, once per script update.
//!
//! The game runs each script function through `script_call` (RVA 0x3DE1F10:
//! thread, function, argc, args, ret, retc). We hook it and tick right after the
//! outermost call on the thread returns, as ScriptHook VI does: natives called there see
//! the script thread the engine set up.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::{hook, memory, natives};

const SCRIPT_CALL: usize = 0x3DE1F10;
/// push r15; push r14; push r12; push rsi; push rdi; push rbp; push rbx; sub rsp, 30h
const SCRIPT_CALL_PROLOGUE: [u8; 14] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x30,
];

type ScriptCall = unsafe extern "C" fn(usize, usize, u32, usize, usize, u32) -> i64;

static ORIGINAL: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

unsafe extern "C" fn script_call(
    thread: usize,
    function: usize,
    argc: u32,
    args: usize,
    ret: usize,
    retc: u32,
) -> i64 {
    DEPTH.with(|d| d.set(d.get() + 1));
    let original: ScriptCall = unsafe { core::mem::transmute(ORIGINAL.load(Ordering::Acquire)) };
    let result = unsafe { original(thread, function, argc, args, ret, retc) };
    let outermost = DEPTH.with(|d| {
        d.set(d.get() - 1);
        d.get() == 0
    });
    if outermost && ORIGINAL.load(Ordering::Relaxed) != 0 {
        crate::script::tick();
    }
    result
}

/// Hooks `script_call`. Returns false, changing nothing, if its code is not as expected.
pub fn install(base: usize) -> bool {
    natives::set_base(base);
    let target = base + SCRIPT_CALL;
    if !memory::matches(target, &SCRIPT_CALL_PROLOGUE) {
        eprintln!("virage: script_call: unexpected code, no tick");
        return false;
    }
    if !hook::install(
        target,
        SCRIPT_CALL_PROLOGUE.len(),
        script_call as *const () as usize,
        &ORIGINAL,
    ) {
        return false;
    }
    eprintln!("virage: tick after script_call");
    true
}
