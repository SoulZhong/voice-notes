//! 只观测系统锁屏,失焦、最小化、切换应用都不算锁屏。查询失败表示未知。

#[cfg(target_os = "macos")]
mod mac {
    use core_foundation_sys::{dictionary::CFDictionaryRef, notification_center::*};
    use objc2::rc::Retained;
    use objc2_foundation::NSString;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

    static LOCKED: AtomicBool = AtomicBool::new(false);
    static UNLOCKS: AtomicU32 = AtomicU32::new(0);
    static LOCK: bool = true;
    static UNLOCK: bool = false;

    extern "C" fn update(
        _: CFNotificationCenterRef,
        observer: *mut c_void,
        _: CFNotificationName,
        _: *const c_void,
        _: CFDictionaryRef,
    ) {
        let locked = std::ptr::eq(observer.cast::<bool>(), &LOCK);
        if LOCKED.swap(locked, Relaxed) && !locked {
            // 休眠期间 webview 可能没有执行过定时器,保留完整的锁定 → 解锁边沿。
            UNLOCKS.fetch_add(1, Relaxed);
        }
    }

    pub fn install() {
        for (name, marker) in [
            ("com.apple.screenIsLocked", &LOCK),
            ("com.apple.screenIsUnlocked", &UNLOCK),
        ] {
            let name = NSString::from_str(name);
            // SAFETY: 在 setup 的主线程注册一次。observer 指向静态标记,回调只比较地址。
            // NSString 与 CFString 可互换,通知中心保留名称直到进程结束。
            unsafe {
                let center = CFNotificationCenterGetDistributedCenter();
                if !center.is_null() {
                    CFNotificationCenterAddObserver(
                        center,
                        std::ptr::from_ref(marker).cast(),
                        update,
                        Retained::as_ptr(&name).cast(),
                        std::ptr::null(),
                        CFNotificationSuspensionBehaviorDeliverImmediately,
                    );
                }
            }
        }
    }

    pub fn sample() -> (Option<bool>, u32) {
        (Some(LOCKED.load(Relaxed)), UNLOCKS.load(Relaxed))
    }
}

#[cfg(target_os = "macos")]
pub use mac::{install, sample};

#[cfg(windows)]
pub fn sample() -> (Option<bool>, u32) {
    use windows_sys::Win32::System::RemoteDesktop::*;
    let mut buffer = std::ptr::null_mut();
    let mut bytes = 0;
    // SAFETY: 只读本会话。检查返回长度和版本后再访问 Level1,由 WTS 释放成功分配的缓冲区。
    unsafe {
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        ) == 0
            || buffer.is_null()
        {
            return (None, 0);
        }
        let info = buffer.cast::<WTSINFOEXW>();
        let locked = if bytes as usize >= std::mem::size_of::<WTSINFOEXW>() && (*info).Level == 1 {
            match (*info).Data.WTSInfoExLevel1.SessionFlags as u32 {
                WTS_SESSIONSTATE_LOCK => Some(true),
                WTS_SESSIONSTATE_UNLOCK => Some(false),
                _ => None,
            }
        } else {
            None
        };
        WTSFreeMemory(buffer.cast());
        (locked, 0)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn sample() -> (Option<bool>, u32) {
    (None, 0)
}
