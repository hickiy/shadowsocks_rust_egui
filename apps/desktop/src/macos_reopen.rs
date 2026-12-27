use std::sync::{
    OnceLock,
    atomic::{AtomicBool, Ordering},
};

use eframe::egui::Context;
use objc2::{
    ffi,
    runtime::{AnyClass, AnyObject, Bool, Imp, Sel},
    sel,
};
use tracing::warn;

static REOPEN: AtomicBool = AtomicBool::new(false);
static CONTEXT: OnceLock<Context> = OnceLock::new();

unsafe extern "C-unwind" fn application_should_handle_reopen(
    _delegate: &AnyObject,
    _selector: Sel,
    _application: &AnyObject,
    _has_visible_windows: Bool,
) -> Bool {
    REOPEN.store(true, Ordering::Release);
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
    Bool::NO
}

pub fn install(ctx: &Context) {
    let Some(class) = AnyClass::get(c"WinitApplicationDelegate") else {
        warn!("无法找到 macOS 应用委托，程序坞唤醒不可用");
        return;
    };
    let _ = CONTEXT.set(ctx.clone());
    // Winit owns the delegate; add only its missing reopen callback without replacing it.
    let callback: Imp = unsafe {
        std::mem::transmute::<
            unsafe extern "C-unwind" fn(&AnyObject, Sel, &AnyObject, Bool) -> Bool,
            Imp,
        >(application_should_handle_reopen)
    };
    #[cfg(target_arch = "aarch64")]
    let encoding = c"B@:@B";
    #[cfg(not(target_arch = "aarch64"))]
    let encoding = c"c@:@c";
    let added = unsafe {
        ffi::class_addMethod(
            class as *const AnyClass as *mut AnyClass,
            sel!(applicationShouldHandleReopen:hasVisibleWindows:),
            callback,
            encoding.as_ptr(),
        )
    };
    if !added.as_bool() {
        warn!("无法注册 macOS 程序坞唤醒回调");
    }
}

pub fn take_reopen() -> bool {
    REOPEN.swap(false, Ordering::AcqRel)
}
