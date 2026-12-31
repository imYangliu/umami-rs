use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{CStr, c_char, c_int, c_void};
use std::ptr;
use std::slice;

use libsqlite3_sys as ffi;
use regex::{Regex, RegexBuilder};
use sqlx::SqliteConnection;

use umami_core::timezone::{
    TimeUnit, format_tz_bucket, resolve_timezone, tz_day_of_week, tz_hour_of_day,
};

thread_local! {
    static REGEX_CACHE: RefCell<HashMap<String, Option<Regex>>> = RefCell::new(HashMap::new());
}

unsafe fn arg_text<'a>(val: *mut ffi::sqlite3_value) -> Option<&'a str> {
    unsafe {
        if ffi::sqlite3_value_type(val) == ffi::SQLITE_NULL {
            return None;
        }
        let ptr = ffi::sqlite3_value_text(val);
        if ptr.is_null() {
            return None;
        }
        let len = ffi::sqlite3_value_bytes(val) as usize;
        let bytes = slice::from_raw_parts(ptr, len);
        std::str::from_utf8(bytes).ok()
    }
}

unsafe fn arg_i64(val: *mut ffi::sqlite3_value) -> Option<i64> {
    unsafe {
        if ffi::sqlite3_value_type(val) == ffi::SQLITE_NULL {
            return None;
        }
        Some(ffi::sqlite3_value_int64(val))
    }
}

unsafe fn set_result_str(ctx: *mut ffi::sqlite3_context, s: &str) {
    unsafe {
        ffi::sqlite3_result_text(
            ctx,
            s.as_ptr() as *const c_char,
            s.len() as c_int,
            ffi::SQLITE_TRANSIENT(),
        );
    }
}

/// `umami_tz_bucket(ts_ms, unit, tz_name) -> TEXT`
unsafe extern "C" fn udf_tz_bucket(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    unsafe {
        if argc != 3 {
            ffi::sqlite3_result_null(ctx);
            return;
        }
        let args = slice::from_raw_parts(argv, 3);
        let (Some(ts_ms), Some(unit_str), Some(tz_str)) =
            (arg_i64(args[0]), arg_text(args[1]), arg_text(args[2]))
        else {
            ffi::sqlite3_result_null(ctx);
            return;
        };
        let Some(unit) = TimeUnit::parse(unit_str) else {
            ffi::sqlite3_result_null(ctx);
            return;
        };
        let tz = resolve_timezone(tz_str);
        match format_tz_bucket(ts_ms, unit, tz) {
            Some(bucket) => set_result_str(ctx, &bucket),
            None => ffi::sqlite3_result_null(ctx),
        }
    }
}

/// `umami_tz_dow(ts_ms, tz_name) -> INTEGER` (0 = Sunday .. 6 = Saturday)
unsafe extern "C" fn udf_tz_dow(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    unsafe {
        if argc != 2 {
            ffi::sqlite3_result_null(ctx);
            return;
        }
        let args = slice::from_raw_parts(argv, 2);
        let (Some(ts_ms), Some(tz_str)) = (arg_i64(args[0]), arg_text(args[1])) else {
            ffi::sqlite3_result_null(ctx);
            return;
        };
        let tz = resolve_timezone(tz_str);
        match tz_day_of_week(ts_ms, tz) {
            Some(dow) => ffi::sqlite3_result_int64(ctx, dow),
            None => ffi::sqlite3_result_null(ctx),
        }
    }
}

/// `umami_tz_hour(ts_ms, tz_name) -> INTEGER` (0..=23)
unsafe extern "C" fn udf_tz_hour(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    unsafe {
        if argc != 2 {
            ffi::sqlite3_result_null(ctx);
            return;
        }
        let args = slice::from_raw_parts(argv, 2);
        let (Some(ts_ms), Some(tz_str)) = (arg_i64(args[0]), arg_text(args[1])) else {
            ffi::sqlite3_result_null(ctx);
            return;
        };
        let tz = resolve_timezone(tz_str);
        match tz_hour_of_day(ts_ms, tz) {
            Some(h) => ffi::sqlite3_result_int64(ctx, h),
            None => ffi::sqlite3_result_null(ctx),
        }
    }
}

/// `regexp(pattern, value) -> INTEGER` (enables native `col REGEXP ?` in SQLite).
unsafe extern "C" fn udf_regexp(
    ctx: *mut ffi::sqlite3_context,
    argc: c_int,
    argv: *mut *mut ffi::sqlite3_value,
) {
    unsafe {
        if argc != 2 {
            ffi::sqlite3_result_int(ctx, 0);
            return;
        }
        let args = slice::from_raw_parts(argv, 2);
        let (Some(pattern), Some(value)) = (arg_text(args[0]), arg_text(args[1])) else {
            ffi::sqlite3_result_int(ctx, 0);
            return;
        };

        let matched = REGEX_CACHE.with(|cell| {
            let mut cache = cell.borrow_mut();
            if cache.len() > 256 && !cache.contains_key(pattern) {
                cache.clear();
            }
            let entry = cache.entry(pattern.to_string()).or_insert_with(|| {
                RegexBuilder::new(pattern)
                    .case_insensitive(true)
                    .build()
                    .ok()
            });
            entry.as_ref().map(|re| re.is_match(value)).unwrap_or(false)
        });

        ffi::sqlite3_result_int(ctx, i32::from(matched));
    }
}

unsafe fn register_fn(
    db: *mut ffi::sqlite3,
    name: &CStr,
    n_arg: c_int,
    func: unsafe extern "C" fn(*mut ffi::sqlite3_context, c_int, *mut *mut ffi::sqlite3_value),
) -> Result<(), sqlx::Error> {
    let rc = unsafe {
        ffi::sqlite3_create_function_v2(
            db,
            name.as_ptr(),
            n_arg,
            ffi::SQLITE_UTF8 | ffi::SQLITE_DETERMINISTIC,
            ptr::null_mut::<c_void>(),
            Some(func),
            None,
            None,
            None,
        )
    };
    if rc != ffi::SQLITE_OK {
        return Err(sqlx::Error::Configuration(
            format!("Failed to register SQLite UDF {:?}: rc={rc}", name).into(),
        ));
    }
    Ok(())
}

/// Registers Umami's native Rust timezone & regex scalar UDFs on an open SQLite connection.
pub async fn register_sqlite_udfs(conn: &mut SqliteConnection) -> Result<(), sqlx::Error> {
    let mut handle = conn.lock_handle().await?;
    let raw_db = handle.as_raw_handle().as_ptr();
    unsafe {
        register_fn(raw_db, c"umami_tz_bucket", 3, udf_tz_bucket)?;
        register_fn(raw_db, c"umami_tz_dow", 2, udf_tz_dow)?;
        register_fn(raw_db, c"umami_tz_hour", 2, udf_tz_hour)?;
        register_fn(raw_db, c"regexp", 2, udf_regexp)?;
    }
    Ok(())
}
