#[cfg(feature = "pointer")]
use std::ffi::CStr;
use std::ffi::{c_char, c_int, c_uchar, c_void};
use std::mem;

use crate::Result;
use crate::error::error_from_handle;
use crate::ffi::{
    self, SQLITE_OK, SQLITE_STATIC, SQLITE_TRANSIENT, SQLITE_UTF8, sqlite3_destructor_type,
    sqlite3_stmt, sqlite3_uint64,
};
#[cfg(any(feature = "functions", feature = "vtab"))]
use crate::ffi::{sqlite3_context, sqlite3_value};
use crate::pragma::Sql;
use crate::util::sqlite3_str::Sqlite3Str;

/// `sqlite3_stmt` or `sqlite3_context`
pub struct Assign<'v>(Inner<'v>);

impl<'v> Assign<'v> {
    #[inline]
    pub(crate) fn stmt(stmt: (*mut sqlite3_stmt, c_int)) -> Self {
        Self(Inner::Stmt(stmt))
    }

    #[cfg(any(feature = "functions", feature = "vtab"))]
    #[inline]
    pub(crate) fn ctx(ctx: (*mut sqlite3_context, &'v [*mut sqlite3_value])) -> Self {
        Self(Inner::Ctx(ctx))
    }

    #[inline]
    pub(crate) fn pragma(sql: &'v mut Sql) -> Self {
        Self(Inner::Pragma(sql))
    }
}

enum Inner<'v> {
    /// Statement parameter
    Stmt((*mut sqlite3_stmt, c_int)),
    /// SQL function or virtual table result
    #[cfg(any(feature = "functions", feature = "vtab"))]
    Ctx((*mut sqlite3_context, &'v [*mut sqlite3_value])),
    /// Pragma parameter
    Pragma(&'v mut Sql),
    /// Test
    #[cfg(test)]
    U,
}
#[cfg(test)]
pub(crate) const SINK: Assign = Assign(Inner::U);

impl Assign<'_> {
    /// error handling
    pub fn decode_result(self, code: c_int) -> Result<()> {
        if code == SQLITE_OK {
            return Ok(());
        }
        Err(match self.0 {
            Inner::Stmt(s) => unsafe { error_from_handle(ffi::sqlite3_db_handle(s.0), code) },
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe {
                error_from_handle(ffi::sqlite3_context_db_handle(x.0), code)
            },
            Inner::Pragma(_) => unreachable!(),
            #[cfg(test)]
            Inner::U => unreachable!(),
        })
    }

    /// `sqlite3_bind_null` or `sqlite3_result_null`
    pub fn assign_null(self) -> Result<()> {
        match self.0 {
            Inner::Stmt(s) => self.decode_result(unsafe { ffi::sqlite3_bind_null(s.0, s.1) }),
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe {
                ffi::sqlite3_result_null(x.0);
                Ok(())
            },
            Inner::Pragma(_) => Err(err!(ffi::SQLITE_MISUSE, "Unsupported value \"NULL\"")),
            #[cfg(test)]
            Inner::U => Ok(()),
        }
    }

    /// `sqlite3_bind_int64` or `sqlite3_result_int64`
    pub fn assign_int(self, i: i64) -> Result<()> {
        match self.0 {
            Inner::Stmt(s) => self.decode_result(unsafe { ffi::sqlite3_bind_int64(s.0, s.1, i) }),
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe {
                ffi::sqlite3_result_int64(x.0, i);
                Ok(())
            },
            Inner::Pragma(sql) => {
                sql.push_int(i);
                Ok(())
            }
            #[cfg(test)]
            Inner::U => Ok(()),
        }
    }

    /// `sqlite3_bind_double` or `sqlite3_result_double`
    pub fn assign_real(self, r: f64) -> Result<()> {
        match self.0 {
            Inner::Stmt(s) => self.decode_result(unsafe { ffi::sqlite3_bind_double(s.0, s.1, r) }),
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe {
                ffi::sqlite3_result_double(x.0, r);
                Ok(())
            },
            Inner::Pragma(sql) => {
                sql.push_real(r);
                Ok(())
            }
            #[cfg(test)]
            Inner::U => Ok(()),
        }
    }

    /// like `sqlite3_bind_zeroblob64` or `sqlite3_result_zeroblob64` for text
    pub fn assign_empty_text(self) -> Result<()> {
        match self.0 {
            Inner::Stmt(s) => self.decode_result(unsafe {
                ffi::sqlite3_bind_text64(
                    s.0,
                    s.1,
                    "".as_ptr().cast::<c_char>(),
                    0,
                    SQLITE_STATIC(),
                    SQLITE_UTF8 as _,
                )
            }),
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe {
                ffi::sqlite3_result_text64(
                    x.0,
                    "".as_ptr().cast::<c_char>(),
                    0,
                    SQLITE_STATIC(),
                    SQLITE_UTF8 as _,
                );
                Ok(())
            },
            Inner::Pragma(sql) => {
                sql.push_string_literal("");
                Ok(())
            }
            #[cfg(test)]
            Inner::U => Ok(()),
        }
    }

    /// `sqlite3_bind_text64` or `sqlite3_result_text64`
    ///
    /// # Safety
    ///
    /// You must be sure that `s` and `destructor` are consistent.
    pub unsafe fn assign_text(self, s: &str, destructor: sqlite3_destructor_type) -> Result<()> {
        unsafe { self.assign_text_slice(s, destructor) }
    }

    /// `sqlite3_bind_text64` or `sqlite3_result_text64`
    ///
    /// # Safety
    /// `t` should be NULL or a pointer to a well-formed UTF8 string of `len`
    /// bytes
    pub unsafe fn assign_raw_text(
        self,
        t: *const c_char,
        len: sqlite3_uint64,
        destructor: sqlite3_destructor_type,
        encoding: c_uchar,
    ) -> Result<()> {
        if len == 0 {
            destroy(t as _, destructor);
            self.assign_empty_text()
        } else {
            match self.0 {
                Inner::Stmt(s) => self.decode_result(unsafe {
                    ffi::sqlite3_bind_text64(s.0, s.1, t, len, destructor, encoding)
                }),
                #[cfg(any(feature = "functions", feature = "vtab"))]
                Inner::Ctx(x) => unsafe {
                    ffi::sqlite3_result_text64(x.0, t, len, destructor, encoding);
                    Ok(())
                },
                Inner::Pragma(sql) => unsafe {
                    let slice = std::slice::from_raw_parts(t as *const u8, len as _);
                    sql.push_string_literal(str::from_utf8(slice)?);
                    Ok(())
                },
                #[cfg(test)]
                Inner::U => {
                    destroy(t as _, destructor);
                    Ok(())
                }
            }
        }
    }

    /// Like `assign_text` with `SQLITE_TRANSIENT`
    #[inline]
    pub fn assign_transient_text<T: AsRef<str>>(self, s: T) -> Result<()> {
        unsafe { self.assign_text(s.as_ref(), SQLITE_TRANSIENT()) }
    }

    /// Like `assign_text` with a byte slice
    ///
    /// # Safety
    ///
    /// You must be sure that `s` and `destructor` are consistent.
    pub unsafe fn assign_text_slice<T: AsRef<[u8]>>(
        self,
        s: T,
        destructor: sqlite3_destructor_type,
    ) -> Result<()> {
        unsafe {
            self.assign_raw_text(
                s.as_ref().as_ptr().cast::<c_char>(),
                s.as_ref().len() as _,
                destructor,
                SQLITE_UTF8 as _,
            )
        }
    }

    /// `sqlite3_bind_blob64` or `sqlite3_result_blob64`
    ///
    /// # Safety
    ///
    /// You must be sure that `b` and `destructor` are consistent.
    #[inline]
    pub unsafe fn assign_blob(self, b: &[u8], destructor: sqlite3_destructor_type) -> Result<()> {
        unsafe { self.assign_raw_blob(b.as_ptr().cast::<c_void>(), b.len() as _, destructor) }
    }

    /// `sqlite3_bind_blob64` or `sqlite3_result_blob64`
    ///
    /// # Safety
    /// `b` should be NULL or a valid pointer to `len` bytes
    pub unsafe fn assign_raw_blob(
        self,
        b: *const c_void,
        len: sqlite3_uint64,
        destructor: sqlite3_destructor_type,
    ) -> Result<()> {
        if len == 0 {
            destroy(b as _, destructor);
            self.assign_zeroblob(0)
        } else {
            match self.0 {
                Inner::Stmt(s) => self.decode_result({
                    unsafe { ffi::sqlite3_bind_blob64(s.0, s.1, b, len, destructor) }
                }),
                #[cfg(any(feature = "functions", feature = "vtab"))]
                Inner::Ctx(x) => unsafe {
                    ffi::sqlite3_result_blob64(x.0, b, len, destructor);
                    Ok(())
                },
                Inner::Pragma(_) => Err(err!(ffi::SQLITE_MISUSE, "Unsupported value \"BLOB\"")),
                #[cfg(test)]
                Inner::U => {
                    destroy(b as _, destructor);
                    Ok(())
                }
            }
        }
    }

    /// Like `assign_blob` with `SQLITE_TRANSIENT`
    #[inline]
    pub fn assign_transient_blob<T: AsRef<[u8]>>(self, b: T) -> Result<()> {
        unsafe { self.assign_blob(b.as_ref(), SQLITE_TRANSIENT()) }
    }

    /// `sqlite3_bind_zeroblob64` or `sqlite3_result_zeroblob64`
    pub fn assign_zeroblob(self, len: u64) -> Result<()> {
        match self.0 {
            Inner::Stmt(s) => {
                self.decode_result(unsafe { ffi::sqlite3_bind_zeroblob64(s.0, s.1, len) })
            }
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => {
                self.decode_result(unsafe { ffi::sqlite3_result_zeroblob64(x.0, len) })
            }
            Inner::Pragma(_) => Err(err!(ffi::SQLITE_MISUSE, "Unsupported value \"BLOB\"")),
            #[cfg(test)]
            Inner::U => Ok(()),
        }
    }

    /// `sqlite3_result_value`
    #[cfg(feature = "functions")]
    pub fn assign_arg(self, idx: usize) -> Result<()> {
        match self.0 {
            Inner::Stmt(_) => Err(err!(ffi::SQLITE_MISUSE, "Unsupported value")),
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe {
                ffi::sqlite3_result_value(x.0, x.1[idx]);
                Ok(())
            },
            Inner::Pragma(_) => Err(err!(ffi::SQLITE_MISUSE, "Unsupported value \"ARG\"")),
            #[cfg(test)]
            Inner::U => Ok(()),
        }
    }

    /// `sqlite3_bind_pointer` or `sqlite3_result_pointer`
    ///
    /// # Safety
    #[cfg(feature = "pointer")]
    pub unsafe fn assign_ptr(
        self,
        ptr: *mut c_void,
        ptr_type: &'static CStr,
        destructor: sqlite3_destructor_type,
    ) -> Result<()> {
        match self.0 {
            Inner::Stmt(s) => self.decode_result(unsafe {
                ffi::sqlite3_bind_pointer(s.0, s.1, ptr, ptr_type.as_ptr(), destructor)
            }),
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe {
                ffi::sqlite3_result_pointer(x.0, ptr, ptr_type.as_ptr(), destructor);
                Ok(())
            },
            Inner::Pragma(_) => Err(err!(ffi::SQLITE_MISUSE, "Unsupported value \"PTR\"")),
            #[cfg(test)]
            Inner::U => {
                destroy(ptr, destructor);
                Ok(())
            }
        }
    }

    /// Like `assign_text` but write it directly
    pub fn write_text<F: FnOnce(&mut dyn std::io::Write) -> Result<()>>(self, cb: F) -> Result<()> {
        let db = match self.0 {
            Inner::Stmt(s) => unsafe { ffi::sqlite3_db_handle(s.0) },
            #[cfg(any(feature = "functions", feature = "vtab"))]
            Inner::Ctx(x) => unsafe { ffi::sqlite3_context_db_handle(x.0) },
            Inner::Pragma(_) => unreachable!(),
            #[cfg(test)]
            Inner::U => unreachable!(),
        };
        let mut str = Sqlite3Str::new(db);
        cb(&mut str)?;
        let (t, len) = str.into_raw()?;
        unsafe { self.assign_raw_text(t, len, Some(ffi::sqlite3_free), SQLITE_UTF8 as _) }
    }
}

fn destroy(ptr: *mut c_void, destructor: sqlite3_destructor_type) {
    if let Some(d) = destructor {
        unsafe {
            #[expect(clippy::transmutes_expressible_as_ptr_casts)] // for Miri
            if mem::transmute::<unsafe extern "C" fn(*mut c_void), isize>(d) == -1 {
                return; // SQLITE_TRANSIENT
            }
            d(ptr);
        }
    }
}

#[cfg(test)]
mod test {
    use std::ptr;

    use crate::Result;
    use crate::ffi::SQLITE_TRANSIENT;
    use crate::types::SINK;

    #[test]
    fn assign_empty_text() -> Result<()> {
        unsafe { SINK.assign_text("", SQLITE_TRANSIENT()) }
    }

    #[test]
    fn assign_empty_blob() -> Result<()> {
        unsafe { SINK.assign_blob("".as_bytes(), SQLITE_TRANSIENT()) }
    }

    #[test]
    fn destroy() {
        super::destroy(ptr::null_mut(), None);
        super::destroy(ptr::null_mut(), SQLITE_TRANSIENT());
    }
}
