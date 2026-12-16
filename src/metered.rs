//! Whether the connection Windows is using is metered (a mobile hotspot, a capped plan), so
//! Rustle can ask for the smaller audio streams on it. Asked of Windows' own connection
//! cost; nothing is sent anywhere.

/// True when Windows says the internet connection is metered: its cost is fixed (a data cap)
/// or variable (pay by use). Unknown, or no connection, counts as not.
#[cfg(windows)]
pub fn is_metered() -> bool {
    use windows::Networking::Connectivity::{NetworkCostType, NetworkInformation};
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else { return false };
    let Ok(cost) = profile.GetConnectionCost() else { return false };
    matches!(cost.NetworkCostType(), Ok(NetworkCostType::Fixed | NetworkCostType::Variable))
}

#[cfg(target_os = "macos")]
pub fn is_metered() -> bool {
    macos::is_metered()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn is_metered() -> bool {
    false
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};

    static EXPENSIVE: AtomicBool = AtomicBool::new(false);
    static MONITOR: OnceLock<()> = OnceLock::new();

    #[repr(C)]
    struct BlockDescriptor {
        reserved: u64,
        size: u64,
    }

    #[repr(C)]
    struct GlobalBlock {
        isa: *const c_void,
        flags: i32,
        reserved: i32,
        invoke: unsafe extern "C" fn(*mut c_void, *mut c_void),
        descriptor: *const BlockDescriptor,
    }

    // SAFETY: static global block descriptor and handler contain no mutable state.
    unsafe impl Sync for GlobalBlock {}
    unsafe impl Sync for BlockDescriptor {}

    #[link(name = "Network", kind = "framework")]
    unsafe extern "C" {
        static _NSConcreteGlobalBlock: c_void;
        fn dispatch_get_global_queue(identifier: isize, flags: usize) -> *mut c_void;
        fn nw_path_monitor_create() -> *mut c_void;
        fn nw_path_monitor_set_queue(monitor: *mut c_void, queue: *mut c_void);
        fn nw_path_monitor_set_update_handler(monitor: *mut c_void, handler: *const c_void);
        fn nw_path_monitor_start(monitor: *mut c_void);
        fn nw_path_is_expensive(path: *mut c_void) -> bool;
    }

    unsafe extern "C" fn on_path(_block: *mut c_void, path: *mut c_void) {
        if !path.is_null() {
            // SAFETY: `path` is a valid nw_path_t provided by Network.framework during the callback.
            EXPENSIVE.store(unsafe { nw_path_is_expensive(path) }, Ordering::Relaxed);
        }
    }

    static DESCRIPTOR: BlockDescriptor = BlockDescriptor { reserved: 0, size: std::mem::size_of::<GlobalBlock>() as u64 };
    static HANDLER: GlobalBlock = GlobalBlock {
        isa: &raw const _NSConcreteGlobalBlock,
        flags: 1 << 28, // BLOCK_IS_GLOBAL
        reserved: 0,
        invoke: on_path,
        descriptor: &DESCRIPTOR,
    };

    pub fn is_metered() -> bool {
        MONITOR.get_or_init(|| unsafe {
            let monitor = nw_path_monitor_create();
            if monitor.is_null() {
                return;
            }
            // QOS_CLASS_UTILITY = 0x11
            let queue = dispatch_get_global_queue(0x11, 0);
            nw_path_monitor_set_queue(monitor, queue);
            nw_path_monitor_set_update_handler(monitor, (&raw const HANDLER).cast());
            nw_path_monitor_start(monitor);
        });
        EXPENSIVE.load(Ordering::Relaxed)
    }
}

/// The audio quality to ask for: what's chosen, unless that is high and a metered connection
/// is to have the smaller streams.
pub fn effective_high(chosen_high: bool, lower_on_metered: bool, metered: bool) -> bool {
    chosen_high && !(lower_on_metered && metered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_high_choice_on_a_metered_connection_with_the_option_on_goes_lower() {
        assert!(effective_high(true, true, false));
        assert!(!effective_high(true, true, true));
        assert!(effective_high(true, false, true));
        assert!(!effective_high(false, true, false));
        assert!(!effective_high(false, false, false));
    }
}
