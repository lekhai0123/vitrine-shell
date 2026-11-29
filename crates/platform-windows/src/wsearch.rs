//! Windows Search (SystemIndex) queries through late-bound ADODB, the documented scripting path.
use crate::wide;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::*;

fn call(d: &IDispatch, name: &str, args: &mut [VARIANT]) -> Result<VARIANT> {
    // IDispatch takes arguments right-to-left.
    args.reverse();
    let w = wide(name);
    // SAFETY: argument array outlives the call; result initialised to VT_EMPTY.
    unsafe {
        let mut id = 0;
        d.GetIDsOfNames(&GUID::zeroed(), &PCWSTR(w.as_ptr()), 1, 0, &mut id)?;
        let p = DISPPARAMS { rgvarg: args.as_mut_ptr(), cArgs: args.len() as u32, ..Default::default() };
        let mut out = VARIANT::default();
        d.Invoke(id, &GUID::zeroed(), 0, DISPATCH_METHOD | DISPATCH_PROPERTYGET, &p, Some(&mut out), None, None)?;
        Ok(out)
    }
}

pub struct SystemIndex(IDispatch);
impl SystemIndex {
    /// COM must be initialised on this thread.
    pub fn open() -> Result<Self> {
        // SAFETY: plain COM activation.
        let conn: IDispatch =
            unsafe { CoCreateInstance(&CLSIDFromProgID(w!("ADODB.Connection"))?, None, CLSCTX_INPROC_SERVER)? };
        let cs = "Provider=Search.CollatorDSO;Extended Properties='Application=Windows';";
        call(&conn, "Open", &mut [VARIANT::from(cs)])?;
        Ok(Self(conn))
    }
    /// Returns the first column of every row as strings.
    pub fn query(&self, sql: &str) -> Result<Vec<String>> {
        let rs = IDispatch::try_from(&call(&self.0, "Execute", &mut [VARIANT::from(sql)])?)?;
        let mut out = vec![];
        if bool::try_from(&call(&rs, "EOF", &mut [])?)? {
            return Ok(out);
        }
        let rows = call(&rs, "GetRows", &mut [])?;
        // SAFETY: GetRows returns a 2-D SAFEARRAY(VARIANT) [field, row]; one field requested.
        unsafe {
            let sa = rows.Anonymous.Anonymous.Anonymous.parray;
            let n = SafeArrayGetUBound(sa, 2)? + 1;
            let mut p = std::ptr::null_mut();
            SafeArrayAccessData(sa, &mut p)?;
            for v in std::slice::from_raw_parts(p as *const VARIANT, n as usize) {
                out.push(BSTR::try_from(v).map(|b| b.to_string()).unwrap_or_default());
            }
            SafeArrayUnaccessData(sa)?;
        }
        Ok(out)
    }
}
