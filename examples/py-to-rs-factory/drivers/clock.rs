use std::ffi::{c_char, c_int, c_void};
use std::sync::OnceLock;

const REAL_TIME: c_int = 0;
const COARSE_REAL_TIME: c_int = 5;
const NEXT_LIBRARY: *mut c_void = -1_isize as *mut c_void;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Moment {
    seconds: i64,
    fraction: i64,
}

fn seconds_ahead() -> i64 {
    static AHEAD: OnceLock<i64> = OnceLock::new();
    *AHEAD.get_or_init(|| {
        let ahead = std::env::var("PY_TO_RS_FACTORY_SECONDS_AHEAD");
        ahead.map_or(0, |ahead| ahead.parse().unwrap_or(0))
    })
}

type ClockGettime = extern "C" fn(c_int, *mut Moment) -> c_int;

unsafe extern "C" {
    fn dlsym(library: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_gettime(clock: c_int, moment: *mut Moment) -> c_int {
    unsafe {
        let real = dlsym(NEXT_LIBRARY, c"clock_gettime".as_ptr());
        let real = std::mem::transmute::<*mut c_void, ClockGettime>(real);
        let failed = real(clock, moment);
        if failed == 0 && matches!(clock, REAL_TIME | COARSE_REAL_TIME) {
            (*moment).seconds += seconds_ahead();
        }
        failed
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn gettimeofday(moment: *mut Moment, _: *mut c_void) -> c_int {
    unsafe {
        let failed = clock_gettime(REAL_TIME, moment);
        (*moment).fraction /= 1000;
        failed
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn time(seconds: *mut i64) -> i64 {
    let mut moment = Moment::default();
    unsafe {
        clock_gettime(REAL_TIME, &mut moment);
        if !seconds.is_null() {
            *seconds = moment.seconds;
        }
    }
    moment.seconds
}
